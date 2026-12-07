//! The native folder picker: IFileOpenDialog with FOS_PICKFOLDERS on Windows,
//! zenity or kdialog on Linux.
//! It blocks, so the app calls it from a worker thread.

use std::path::{Path, PathBuf};

#[cfg(windows)]
pub fn pick_folder(start: Option<&Path>) -> Option<PathBuf> {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::System::Console::GetConsoleWindow;
    use windows::Win32::UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName,
        SIGDN_FILESYSPATH,
    };
    use windows::core::{HSTRING, w};

    unsafe {
        let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok();
        let picked = (|| -> windows::core::Result<Option<PathBuf>> {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetOptions(dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
            dialog.SetTitle(w!("Choose your music library"))?;
            if let Some(start) = start.filter(|p| p.is_dir()) {
                if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(start.as_os_str()), None) {
                    let _ = dialog.SetFolder(&item);
                }
            }
            let owner = GetConsoleWindow();
            if dialog.Show(Some(owner)).is_err() {
                return Ok(None);
            }
            let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = name.to_string().ok().map(PathBuf::from);
            CoTaskMemFree(Some(name.0 as *const _));
            Ok(path)
        })();
        if initialized {
            CoUninitialize();
        }
        picked.ok().flatten()
    }
}

/// zenity, else kdialog. Both need a graphical session; with neither, the
/// library path is typed into the box instead.
#[cfg(not(windows))]
pub fn pick_folder(start: Option<&Path>) -> Option<PathBuf> {
    use std::process::{Command, Stdio};
    let start = start.filter(|p| p.is_dir()).map(|p| format!("{}/", p.display()));
    let mut zenity = Command::new("zenity");
    zenity.args(["--file-selection", "--directory", "--title=Choose your music library"]);
    if let Some(start) = &start {
        zenity.arg(format!("--filename={start}"));
    }
    let mut kdialog = Command::new("kdialog");
    kdialog.args(["--title", "Choose your music library", "--getexistingdirectory"]).arg(start.as_deref().unwrap_or("."));
    for mut command in [zenity, kdialog] {
        let Ok(output) = command.stdin(Stdio::null()).stderr(Stdio::null()).output() else { continue };
        if !output.status.success() {
            return None;
        }
        let path = String::from_utf8(output.stdout).ok()?;
        let path = PathBuf::from(path.trim_end_matches(['\n', '\r']));
        return path.is_dir().then_some(path);
    }
    None
}
