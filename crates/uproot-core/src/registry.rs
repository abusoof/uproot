//! Registry access, and lossless copies of keys for backups.

use crate::model::{Hive, RegLocation};
use anyhow::{Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io;
use winreg::enums::*;
use winreg::types::FromRegValue;
use winreg::{RegKey, RegValue};

pub const UNINSTALL: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall";
pub const UNINSTALL_32: &str =
    "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall";

/// Opens `HKCU` without the process-wide cache, or `HKLM`.
pub fn root(hive: Hive) -> RegKey {
    RegKey::predef(match hive {
        Hive::Hklm => HKEY_LOCAL_MACHINE,
        Hive::Hkcu => HKEY_CURRENT_USER,
    })
}

pub fn open(key: &RegLocation) -> io::Result<RegKey> {
    root(key.hive).open_subkey_with_flags(&key.path, KEY_READ | KEY_WOW64_64KEY)
}

pub fn open_write(key: &RegLocation) -> io::Result<RegKey> {
    root(key.hive).open_subkey_with_flags(&key.path, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY)
}

pub fn exists(key: &RegLocation) -> bool {
    open(key).is_ok()
}

/// A string value; anything missing or of another type reads as empty.
pub fn text(key: &RegKey, name: &str) -> String {
    key.get_value::<String, _>(name)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

pub fn delete_key(key: &RegLocation) -> io::Result<()> {
    let (parent, name) = key
        .path
        .rsplit_once('\\')
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    if name.is_empty() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let parent = open_write(&RegLocation::new(key.hive, parent))?;
    parent.delete_subkey_all(name)
}

fn type_id(kind: &RegType) -> u32 {
    kind.clone() as u32
}

fn type_from(id: u32) -> RegType {
    match id {
        1 => REG_SZ,
        2 => REG_EXPAND_SZ,
        3 => REG_BINARY,
        4 => REG_DWORD,
        5 => REG_DWORD_BIG_ENDIAN,
        6 => REG_LINK,
        7 => REG_MULTI_SZ,
        8 => REG_RESOURCE_LIST,
        9 => REG_FULL_RESOURCE_DESCRIPTOR,
        10 => REG_RESOURCE_REQUIREMENTS_LIST,
        11 => REG_QWORD,
        _ => REG_NONE,
    }
}

/// A registry value with its exact type and bytes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ValueDump {
    pub name: String,
    pub kind: u32,
    pub data: String,
}

impl ValueDump {
    pub fn new(name: &str, value: &RegValue) -> Self {
        Self {
            name: name.to_string(),
            kind: type_id(&value.vtype),
            data: STANDARD.encode(&value.bytes),
        }
    }

    pub fn write(&self, key: &RegKey) -> Result<()> {
        let bytes = STANDARD.decode(&self.data)?;
        let value = RegValue {
            vtype: type_from(self.kind),
            bytes: bytes.into(),
        };
        key.set_raw_value(&self.name, &value)?;
        Ok(())
    }
}

/// A registry key with everything below it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct KeyDump {
    pub values: Vec<ValueDump>,
    pub keys: Vec<(String, KeyDump)>,
}

impl KeyDump {
    pub fn read(key: &RegLocation) -> Result<Self> {
        Self::read_open(&open(key)?).with_context(|| format!("cannot back up {}", key.display()))
    }

    fn read_open(key: &RegKey) -> Result<Self> {
        let mut dump = Self::default();
        for value in key.enum_values() {
            let (name, value) = value?;
            dump.values.push(ValueDump::new(&name, &value));
        }
        for name in key.enum_keys() {
            let name = name?;
            let child = key.open_subkey_with_flags(&name, KEY_READ | KEY_WOW64_64KEY)?;
            dump.keys.push((name, Self::read_open(&child)?));
        }
        Ok(dump)
    }

    /// Writes the copy back. Values that exist again are left as they are.
    pub fn write(&self, key: &RegLocation) -> Result<()> {
        let (opened, _) = root(key.hive)
            .create_subkey_with_flags(&key.path, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY)?;
        for value in &self.values {
            if opened.get_raw_value(&value.name).is_err() {
                value.write(&opened)?;
            }
        }
        for (name, child) in &self.keys {
            child.write(&key.child(name))?;
        }
        Ok(())
    }
}

/// Windows Installer stores product codes with their digits reordered.
pub fn pack_guid(guid: &str) -> Option<String> {
    let hex: Vec<char> = guid
        .trim()
        .trim_start_matches('{')
        .trim_end_matches('}')
        .chars()
        .filter(|c| *c != '-')
        .collect();
    if hex.len() != 32 || !hex.iter().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = String::with_capacity(32);
    let mut at = 0;
    for len in [8, 4, 4, 2, 2, 2, 2, 2, 2, 2, 2] {
        out.extend(hex[at..at + len].iter().rev());
        at += len;
    }
    Some(out.to_uppercase())
}

/// The files that Windows Installer put in place, for each of the products.
/// Takes a moment: there is only one long list for all products together.
pub fn msi_files(products: &[String]) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    let packed: HashMap<String, &String> = products
        .iter()
        .filter_map(|p| Some((pack_guid(p)?, p)))
        .collect();
    let users = RegLocation::new(
        Hive::Hklm,
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Installer\\UserData",
    );
    let Ok(opened) = open(&users) else {
        return out;
    };
    for user in opened.enum_keys().flatten() {
        let Ok(components) = open(&users.child(&user).child("Components")) else {
            continue;
        };
        for id in components.enum_keys().flatten() {
            let Ok(component) = components.open_subkey(&id) else {
                continue;
            };
            for (product, value) in component.enum_values().flatten() {
                let Some(product) = packed.get(&product.to_uppercase()) else {
                    continue;
                };
                let path = String::from_reg_value(&value).unwrap_or_default();
                // The others are registry keys, such as `02:\Software\...`.
                if path.get(1..3) == Some(":\\") {
                    out.entry(product.to_string()).or_default().push(path);
                }
            }
        }
    }
    out
}

pub fn is_guid(text: &str) -> bool {
    text.starts_with('{') && text.ends_with('}') && pack_guid(text).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_product_codes() {
        assert_eq!(
            pack_guid("{90160000-008C-0000-0000-0000000FF1CE}").as_deref(),
            Some("00006109C80000000000000000F01FEC")
        );
        assert_eq!(pack_guid("{nope}"), None);
        assert!(!is_guid("Foo"));
    }

    #[test]
    fn a_key_survives_backup_and_restore() {
        let key = RegLocation::new(Hive::Hkcu, "Software\\UprootTest_Registry");
        let _ = delete_key(&key);
        let (k, _) = root(Hive::Hkcu).create_subkey(&key.path).unwrap();
        k.set_value("text", &"Δοκιμή").unwrap();
        k.set_value("number", &7u32).unwrap();
        k.set_raw_value(
            "expand",
            &RegValue {
                vtype: REG_EXPAND_SZ,
                bytes: vec![b'%', 0, 0, 0].into(),
            },
        )
        .unwrap();
        k.create_subkey("a\\b")
            .unwrap()
            .0
            .set_value("", &"x")
            .unwrap();

        let dump = KeyDump::read(&key).unwrap();
        delete_key(&key).unwrap();
        assert!(!exists(&key));
        dump.write(&key).unwrap();
        assert_eq!(KeyDump::read(&key).unwrap(), dump);
        delete_key(&key).unwrap();
    }
}
