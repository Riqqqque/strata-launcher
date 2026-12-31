//! The few Windows calls the standard library doesn't cover.
use crate::store::Res;
use std::{
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    ptr,
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LocalFree, WAIT_OBJECT_0},
    Security::Cryptography::{
        BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom, CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN,
        CryptProtectData, CryptUnprotectData,
    },
    System::{
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
        SystemInformation::{GetLocalTime, GlobalMemoryStatusEx, MEMORYSTATUSEX},
        Threading::{
            CreateEventW, GetCurrentProcess, INFINITE, SetEvent, SetProcessWorkingSetSize, WaitForSingleObject,
        },
    },
    UI::{
        Controls::Dialogs::{
            GetOpenFileNameW, GetSaveFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT,
            OFN_PATHMUSTEXIST, OPENFILENAMEW,
        },
        Shell::{
            FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING,
            SHFILEOPSTRUCTW, SHFileOperationW, ShellExecuteW,
        },
        WindowsAndMessaging::{
            ASFW_ANY, AllowSetForegroundWindow, EnumWindows, GetForegroundWindow, GetWindowThreadProcessId,
            IsWindowVisible, SPI_GETCLIENTAREAANIMATION, SW_SHOWNORMAL, SystemParametersInfoW,
        },
    },
};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Unguessable bytes for a sign-in.
pub fn random() -> Res<[u8; 32]> {
    let mut b = [0; 32];
    // SAFETY: the buffer has the length given.
    let code = unsafe { BCryptGenRandom(ptr::null_mut(), b.as_mut_ptr(), 32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    if code == 0 { Ok(b) } else { Err("Windows couldn't make a random number.".into()) }
}

/// Runs one of the two Windows calls that encrypt for the current user, and copies what it returns.
fn protected(data: &[u8], lock: bool) -> Option<Vec<u8>> {
    let from = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut to = CRYPT_INTEGER_BLOB::default();
    let (none, quiet) = (ptr::null(), CRYPTPROTECT_UI_FORBIDDEN);
    // SAFETY: `from` is only read, and `to` is freed right after it was copied.
    unsafe {
        let done = if lock {
            CryptProtectData(&from, none, none as _, none as _, none as _, quiet, &mut to)
        } else {
            CryptUnprotectData(&from, ptr::null_mut(), none as _, none as _, none as _, quiet, &mut to)
        };
        if done == 0 || to.pbData.is_null() {
            return None;
        }
        let out = std::slice::from_raw_parts(to.pbData, to.cbData as usize).to_vec();
        LocalFree(to.pbData as _);
        Some(out)
    }
}
pub fn lock(data: &[u8]) -> Res<Vec<u8>> {
    protected(data, true).ok_or("Windows couldn't encrypt the sign-in, so it wasn't saved.".into())
}
/// `None` when it is damaged or belongs to another Windows user.
pub fn unlock(data: &[u8]) -> Option<Vec<u8>> {
    protected(data, false)
}

/// Moves a file or folder to the Recycle Bin. Windows asks first if it is too big to be kept there.
pub fn recycle(path: &Path) -> Res<()> {
    let full = std::path::absolute(path).map_err(|e| e.to_string())?;
    let mut from = wide(&full.to_string_lossy().replace('/', "\\"));
    from.push(0); // The list of paths ends with a second zero.
    let mut op = SHFILEOPSTRUCTW {
        hwnd: ptr::null_mut(),
        wFunc: FO_DELETE,
        pFrom: from.as_ptr(),
        pTo: ptr::null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_WANTNUKEWARNING) as u16,
        fAnyOperationsAborted: 0,
        hNameMappings: ptr::null_mut(),
        lpszProgressTitle: ptr::null(),
    };
    // SAFETY: `op` and the double-terminated path it points to live until the call returns.
    let code = unsafe { SHFileOperationW(&mut op) };
    if code == 0 && op.fAnyOperationsAborted == 0 && !path.exists() {
        return Ok(());
    }
    Err("Couldn't move it to the Recycle Bin. Close the game and any open files, then try again.".into())
}

pub fn total_ram_mb() -> u32 {
    let size = size_of::<MEMORYSTATUSEX>() as u32;
    let mut m = MEMORYSTATUSEX { dwLength: size, ..Default::default() };
    // SAFETY: `m` is a valid struct with its length set.
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 { 8192 } else { (m.ullTotalPhys >> 20) as u32 }
}

/// Lets a running game have the memory a hidden launcher isn't using.
pub fn give_back_memory() {
    // SAFETY: the handle always means this process, and the two maximums ask Windows to trim it.
    unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) };
}

/// Whether Windows itself shows animations.
pub fn animations() -> bool {
    let mut on = 1i32;
    // SAFETY: the setting is a BOOL, and `on` lives through the call.
    unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, &mut on as *mut i32 as _, 0) };
    on != 0
}

/// Local time for logs.
pub fn clock() -> String {
    let mut t = Default::default();
    // SAFETY: `t` is a valid place for the answer.
    unsafe { GetLocalTime(&mut t) };
    format!(
        "{}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    )
}

/// The local day since 1970 and the second of that day.
pub fn today() -> (u32, u32) {
    let mut t = Default::default();
    // SAFETY: `t` is a valid place for the answer.
    unsafe { GetLocalTime(&mut t) };
    let (m, d) = (i64::from(t.wMonth), i64::from(t.wDay));
    // Years that start in March have their leap day at the end.
    let y = i64::from(t.wYear) - i64::from(m <= 2);
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * ((m + 9) % 12) + 2) / 5 + d - 1 - 719_468;
    (days as u32, u32::from(t.wHour) * 3600 + u32::from(t.wMinute) * 60 + u32::from(t.wSecond))
}

/// "Windows 10.0.26200", as `cmd` reports it.
pub fn version() -> String {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let ask = || {
        let out = Command::new("cmd").args(["/d", "/c", "ver"]).creation_flags(0x0800_0000).output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        Some(text.trim().replace(['[', ']'], "").replace("Microsoft ", "").replace("Version ", ""))
    };
    NAME.get_or_init(|| ask().unwrap_or("Windows".into())).clone()
}

/// Puts text on the clipboard.
pub fn copy(text: &str) -> Res<()> {
    const UNICODE_TEXT: u32 = 13;
    let data = wide(&text.replace("\r\n", "\n").replace('\n', "\r\n").replace('\0', ""));
    // SAFETY: the memory is big enough for `data`, and Windows owns it once SetClipboardData succeeds.
    let done = unsafe {
        if OpenClipboard(ptr::null_mut()) == 0 {
            return Err("Another app is using the clipboard. Try again.".into());
        }
        EmptyClipboard();
        let mem = GlobalAlloc(GMEM_MOVEABLE, data.len() * 2);
        let to = GlobalLock(mem) as *mut u16;
        let done = !to.is_null() && {
            ptr::copy_nonoverlapping(data.as_ptr(), to, data.len());
            GlobalUnlock(mem);
            !SetClipboardData(UNICODE_TEXT, mem).is_null()
        };
        CloseClipboard();
        done
    };
    if done { Ok(()) } else { Err("Couldn't copy the report.".into()) }
}

/// Asks for a file with Windows' own dialog. `None` when the player changed their mind.
pub fn pick_file(title: &str, kinds: &str, from: Option<&Path>) -> Option<PathBuf> {
    file_dialog(title, kinds, "", from, false)
}
pub fn save_file(title: &str, kinds: &str, name: &str) -> Option<PathBuf> {
    file_dialog(title, kinds, name, None, true)
}
/// `kinds` is a name and its patterns, like `Modpacks|*.zip;*.mrpack`.
fn file_dialog(title: &str, kinds: &str, name: &str, from: Option<&Path>, save: bool) -> Option<PathBuf> {
    #[cfg(feature = "drive")]
    if let Ok(file) = std::env::var("STRATA_FILE") {
        return std::fs::read_to_string(file).ok().map(|p| p.trim().into());
    }
    let (title, filter) = (wide(title), wide(&(kinds.replace('|', "\0") + "\0")));
    let from = from.map(|p| wide(&p.to_string_lossy().replace('/', "\\")));
    let mut path = wide(name);
    path.resize(32768, 0);
    let ext = wide(kinds.rsplit('.').next().unwrap_or(""));
    let mut ask = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        lpstrFilter: filter.as_ptr(),
        lpstrFile: path.as_mut_ptr(),
        nMaxFile: path.len() as u32,
        lpstrInitialDir: from.as_ref().map_or(ptr::null(), |f| f.as_ptr()),
        lpstrTitle: title.as_ptr(),
        lpstrDefExt: ext.as_ptr(),
        Flags: OFN_EXPLORER
            | OFN_NOCHANGEDIR
            | OFN_PATHMUSTEXIST
            | if save { OFN_OVERWRITEPROMPT } else { OFN_FILEMUSTEXIST },
        // SAFETY: only reads which window is active. Owning the dialog keeps it in front of ours.
        hwndOwner: unsafe { GetForegroundWindow() },
        ..Default::default()
    };
    // SAFETY: every buffer above outlives the call, and `path` has the length given.
    let done = unsafe { if save { GetSaveFileNameW(&mut ask) } else { GetOpenFileNameW(&mut ask) } };
    let end = path.iter().position(|c| *c == 0).unwrap_or(0);
    (done != 0 && end > 0).then(|| String::from_utf16_lossy(&path[..end]).into())
}

/// Opens the folder a file is in, with the file selected.
pub fn show_file(path: &Path) -> Res<()> {
    let path = path.to_string_lossy().replace('/', "\\");
    let arg = format!("/select,\"{path}\"");
    Command::new("explorer.exe").raw_arg(arg).spawn().map(|_| ()).map_err(|e| format!("Couldn't open it: {e}"))
}

/// Whether the process has put a window on screen yet.
pub fn has_window(pid: u32) -> bool {
    struct Look {
        pid: u32,
        found: bool,
    }
    unsafe extern "system" fn each(hwnd: HWND, look: LPARAM) -> i32 {
        // SAFETY: `look` is the struct passed to EnumWindows below, alive for the whole call.
        let look = unsafe { &mut *(look as *mut Look) };
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        look.found |= pid == look.pid && unsafe { IsWindowVisible(hwnd) } != 0;
        !look.found as i32
    }
    let mut look = Look { pid, found: false };
    // SAFETY: the callback only uses `look` during this call.
    unsafe { EnumWindows(Some(each), &mut look as *mut Look as LPARAM) };
    look.found
}

/// One launcher per data folder. A second start asks the first one to show itself.
pub struct Only(HANDLE);
// SAFETY: event handles may be used from any thread.
unsafe impl Send for Only {}

impl Only {
    pub fn claim(home: &Path) -> Option<Self> {
        let name: String =
            home.to_string_lossy().to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
        let name = wide(&format!("Local\\strata-{}", crate::net::sha1_hex(name.as_bytes())));
        // SAFETY: `name` is zero-terminated and outlives the call.
        unsafe {
            let event = CreateEventW(ptr::null(), 0, 0, name.as_ptr());
            if !event.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
                AllowSetForegroundWindow(ASFW_ANY);
                SetEvent(event);
                return None;
            }
            Some(Self(event))
        }
    }
    /// Blocks until another start asks for the window.
    pub fn wait(&self) -> bool {
        // SAFETY: the handle stays open for the life of the process.
        !self.0.is_null() && unsafe { WaitForSingleObject(self.0, INFINITE) } == WAIT_OBJECT_0
    }
}

/// Opens a folder in Explorer or a file in its usual app.
/// Where a DNS service entry points: a name and a port. The standard library can only look up addresses.
pub fn srv(name: &str) -> Option<(String, u16)> {
    use windows_sys::Win32::NetworkManagement::Dns::{
        DNS_QUERY_STANDARD, DNS_RECORDA, DNS_TYPE_SRV, DnsFree, DnsFreeRecordList, DnsQuery_W,
    };
    let mut first: *mut DNS_RECORDA = ptr::null_mut();
    // SAFETY: the name ends in a zero, and Windows fills `first` with a list that is freed below.
    let code = unsafe {
        DnsQuery_W(
            wide(name).as_ptr(),
            DNS_TYPE_SRV,
            DNS_QUERY_STANDARD,
            ptr::null_mut(),
            &raw mut first,
            ptr::null_mut(),
        )
    };
    if code != 0 || first.is_null() {
        return None;
    }
    let mut found = None;
    let mut at = first;
    while !at.is_null() {
        // SAFETY: every record in the list is valid until it is freed, and the type says which part of the union is.
        // The wide form of the call writes wide text, whatever the declared type says.
        let record = unsafe { &*at };
        if record.wType == DNS_TYPE_SRV {
            let (target, port) = unsafe { (record.Data.SRV.pNameTarget as *const u16, record.Data.SRV.wPort) };
            let length = (0..256).take_while(|i| !target.is_null() && unsafe { *target.add(*i) } != 0).count();
            if length > 0 && length < 256 {
                let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(target, length) });
                found = Some((text, port));
                break;
            }
        }
        at = record.pNext;
    }
    unsafe { DnsFree(first.cast(), DnsFreeRecordList) };
    found
}

pub fn open(path: &Path) -> Res<()> {
    let full = std::path::absolute(path).map_err(|e| e.to_string())?;
    if !full.exists() {
        return Err(format!("{} isn't there yet.", full.display()));
    }
    Command::new("explorer.exe").arg(full).spawn().map(|_| ()).map_err(|e| format!("Couldn't open it: {e}"))
}

/// Opens a web page in the default browser.
pub fn browse(url: &str) -> Res<()> {
    if !url.starts_with("https://") && !cfg!(feature = "drive") {
        return Err("That link isn't safe to open.".into());
    }
    // Tests act as the browser themselves.
    #[cfg(feature = "drive")]
    if let Ok(file) = std::env::var("STRATA_BROWSER_FILE") {
        return std::fs::write(file, url).map_err(|e| e.to_string());
    }
    let (verb, url) = (wide("open"), wide(url));
    // SAFETY: both texts are zero-terminated and outlive the call.
    let code =
        unsafe { ShellExecuteW(ptr::null_mut(), verb.as_ptr(), url.as_ptr(), ptr::null(), ptr::null(), SW_SHOWNORMAL) };
    if code as usize > 32 { Ok(()) } else { Err("Couldn't open your browser.".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::{
        DataExchange::GetClipboardData,
        StationsAndDesktops::{CreateWindowStationW, GetProcessWindowStation, SetProcessWindowStation},
    };

    /// Uses a window station of its own, so the real clipboard is never touched.
    #[test]
    fn copied_text_reads_back() {
        // SAFETY: plain calls with valid arguments, and the text ends with a zero.
        unsafe {
            let own = CreateWindowStationW(ptr::null(), 0, 0x37F, ptr::null());
            assert!(!own.is_null());
            let real = GetProcessWindowStation();
            assert!(SetProcessWindowStation(own) != 0);
            let copied = copy("one\ntwo é");
            let mut text = vec![];
            if OpenClipboard(ptr::null_mut()) != 0 {
                let mem = GetClipboardData(13);
                let mut p = GlobalLock(mem) as *const u16;
                while !p.is_null() && *p != 0 {
                    text.push(*p);
                    p = p.add(1);
                }
                CloseClipboard();
            }
            SetProcessWindowStation(real);
            copied.unwrap();
            assert_eq!(String::from_utf16(&text).unwrap(), "one\r\ntwo é");
        }
    }
}
