//! Регистрация в Windows для текущего пользователя (без прав администратора).
//! Сам выбор «по умолчанию» Windows разрешает делать только пользователю,
//! поэтому после регистрации открываем нужную страницу Параметров.
use crate::files::EXTENSIONS;
use std::{io, path::PathBuf};
use winreg::{enums::HKEY_CURRENT_USER, RegKey};

const PROG_ID: &str = "Kadr.Image";
const APP_KEY: &str = r"Software\Kadr";

pub fn install_path() -> io::Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .ok_or_else(|| io::Error::other("нет переменной LOCALAPPDATA"))?;
    Ok(PathBuf::from(base).join(r"Programs\Kadr\kadr.exe"))
}

/// Копирует себя в постоянное место и регистрирует как просмотрщик.
pub fn install() -> io::Result<PathBuf> {
    let exe = install_path()?;
    let current = std::env::current_exe()?;
    if !same_file(&current, &exe) {
        std::fs::create_dir_all(exe.parent().unwrap())?;
        // Запущенный exe нельзя перезаписать, но можно переименовать:
        // открытые окна доработают на старой версии.
        let old = exe.with_extension("old.exe");
        let _ = std::fs::remove_file(&old);
        let moved = std::fs::rename(&exe, &old).is_ok();
        if let Err(e) = std::fs::copy(&current, &exe) {
            if moved {
                let _ = std::fs::rename(&old, &exe);
            }
            return Err(e);
        }
        let _ = std::fs::remove_file(&old);
    }
    let exe_str = exe.display().to_string();
    let command = format!("\"{exe_str}\" \"%1\"");
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let set = |path: &str, name: &str, value: &str| -> io::Result<()> {
        hkcu.create_subkey(path)?.0.set_value(name, &value)
    };

    let class = format!(r"Software\Classes\{PROG_ID}");
    set(&class, "", "Изображение")?;
    set(&format!(r"{class}\DefaultIcon"), "", &format!("\"{exe_str}\",0"))?;
    set(&format!(r"{class}\shell\open\command"), "", &command)?;

    let app = r"Software\Classes\Applications\kadr.exe";
    set(app, "FriendlyAppName", "Kadr")?;
    set(&format!(r"{app}\shell\open\command"), "", &command)?;

    let caps = format!(r"{APP_KEY}\Capabilities");
    set(&caps, "ApplicationName", "Kadr")?;
    set(&caps, "ApplicationDescription", "Быстрый просмотрщик изображений")?;
    set(&caps, "ApplicationIcon", &format!("\"{exe_str}\",0"))?;
    for ext in EXTENSIONS {
        set(&format!(r"{caps}\FileAssociations"), &format!(".{ext}"), PROG_ID)?;
        set(&format!(r"{app}\SupportedTypes"), &format!(".{ext}"), "")?;
        set(&format!(r"Software\Classes\.{ext}\OpenWithProgids"), PROG_ID, "")?;
    }
    set(r"Software\RegisteredApplications", "Kadr", &caps)?;
    notify_shell();
    Ok(exe)
}

/// Убирает только то, что создала `install`.
pub fn uninstall() -> io::Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let _ = hkcu.delete_subkey_all(format!(r"Software\Classes\{PROG_ID}"));
    let _ = hkcu.delete_subkey_all(r"Software\Classes\Applications\kadr.exe");
    let _ = hkcu.delete_subkey_all(APP_KEY);
    let write = winreg::enums::KEY_WRITE;
    if let Ok(k) = hkcu.open_subkey_with_flags(r"Software\RegisteredApplications", write) {
        let _ = k.delete_value("Kadr");
    }
    for ext in EXTENSIONS {
        let path = format!(r"Software\Classes\.{ext}\OpenWithProgids");
        if let Ok(k) = hkcu.open_subkey_with_flags(path, write) {
            let _ = k.delete_value(PROG_ID);
        }
    }
    notify_shell();
    Ok(())
}

pub fn open_default_apps_settings() {
    let _ = std::process::Command::new("explorer.exe")
        .arg("ms-settings:defaultapps?registeredAppUser=Kadr")
        .spawn();
}

fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

fn notify_shell() {
    #[link(name = "shell32")]
    extern "system" {
        fn SHChangeNotify(event: i32, flags: u32, a: *const u8, b: *const u8);
    }
    const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
    // SAFETY: для SHCNE_ASSOCCHANGED оба указателя должны быть нулевыми.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, 0, std::ptr::null(), std::ptr::null()) }
}
