//! Read-only look at what Uproot sees on this computer.
//!
//! ```text
//! cargo run --example inspect                  list programs
//! cargo run --example inspect -- "vlc"         show what would be offered for removal
//! ```

use std::time::Instant;
use uproot_core::{fingerprint::Fingerprint, inventory, model::Mode, scan};

fn main() {
    let start = Instant::now();
    let programs = inventory::list();
    let Some(query) = std::env::args().nth(1).map(|q| q.to_lowercase()) else {
        for p in &programs {
            println!(
                "{:?}\t{:?}\t{:?}\t{}{}\t{}\t{:?}",
                p.kind,
                p.hidden,
                p.guard,
                p.name,
                if p.broken { " [broken]" } else { "" },
                p.version,
                p.install_location
            );
        }
        println!("{} programs in {:?}", programs.len(), start.elapsed());
        return;
    };
    for program in programs
        .iter()
        .filter(|p| p.name.to_lowercase().contains(&query))
    {
        println!("== {} ({})", program.name, program.id);
        let print = Fingerprint::capture(program, &programs);
        println!(
            "   aliases {:?}, hints {:?}, publishers {:?}, twin {:?}",
            print.aliases, print.hints, print.publishers, print.twin
        );
        println!(
            "   still installed: {}, command: {:?}",
            print.still_installed(),
            uproot_core::uninstall::command_for(&print, Mode::Eradicate)
        );
        let start = Instant::now();
        let found = scan::scan(&print, Mode::Eradicate);
        for item in &found {
            println!(
                "   {} {:?}/{:?} {:>12} {}{}",
                if item.preselected { "[x]" } else { "[ ]" },
                item.confidence,
                item.reason,
                item.size_bytes,
                item.display,
                item.shared_with
                    .as_ref()
                    .map(|s| format!("   <- shared with {s}"))
                    .unwrap_or_default()
            );
        }
        println!("   {} items in {:?}", found.len(), start.elapsed());
    }
}
