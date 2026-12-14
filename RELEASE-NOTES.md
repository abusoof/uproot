First public version.

**Which file do I need?** Almost everyone: `x64-setup.exe`.

| File | For |
| --- | --- |
| `x64-setup.exe` | Windows 10 and 11, the usual choice |
| `x64-portable.zip` | The same, without installation: unpack it and start `Uproot.exe` |
| `arm64-…` | Computers with a Snapdragon or other ARM processor |
| `x86-…` | Old 32-bit Windows 10 only |

Windows may warn that the publisher is unknown, because the files are not signed
yet. `SHA256SUMS.txt` lets you check your download.

**How well is it tested?** The engine removed 13 well-known programs inside Windows
Sandbox, among them Firefox, Steam, Zoom, GIMP and Visual Studio Code. No removal
failed, and every removal could be undone. Not tried yet:

- the ARM and 32-bit versions on a real computer
- stopping a service while it runs, and creating a restore point
- the setup on a computer without WebView2, which it then has to download

Keep the backup turned on, and please report what goes wrong under *Issues*.

---

الإصدار الأول. **أي ملف أحتاج؟** في الغالب `x64-setup.exe`. وإذا أردت نسخة بدون تثبيت
فنزّل `x64-portable.zip` وفك ضغطه وشغّل `Uproot.exe`.

قد يحذرك ويندوز من أن الناشر غير معروف، لأن الملفات غير موقعة رقميًا بعد.

**ما الذي جُرّب؟** أزال محرك البرنامج 13 برنامجًا معروفًا داخل بيئة معزولة، منها Firefox وSteam
وZoom وGIMP وVisual Studio Code، بلا أي فشل، ونجح التراجع فيها كلها. وما لم يُجرَّب بعد:

- نسختا ARM و32-bit على جهاز حقيقي
- إيقاف خدمة وهي تعمل، وإنشاء نقطة استعادة
- التثبيت على جهاز بلا WebView2، إذ يحتاج المثبّت عندها إلى تنزيله

اترك النسخ الاحتياطي مفعّلًا، وأخبرنا في *Issues* إذا واجهت مشكلة.
