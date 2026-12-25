use std::time::{SystemTime, UNIX_EPOCH};
use windows::Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Foundation::UNICODE_STRING;
use windows::Win32::Foundation::HWND;
use windows::Win32::Foundation::LPARAM;
use windows::core::PWSTR;
use windows::Win32::System::ProcessStatus::K32EnumProcesses;
use windows::Win32::System::Threading::OpenProcess;
use windows::Win32::System::Threading::QueryFullProcessImageNameW;
use windows::Win32::System::Threading::PROCESS_NAME_FORMAT;
use windows::Win32::System::Threading::PROCESS_NAME_NATIVE;
use windows::Win32::System::Threading::PROCESS_NAME_WIN32;
use windows::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;
use windows::Win32::UI::WindowsAndMessaging::EnumWindows;
use windows::Win32::UI::WindowsAndMessaging::GetWindowTextLengthW;
use windows::Win32::UI::WindowsAndMessaging::GetWindowTextW;
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

#[derive(Debug, Clone)]
pub struct PlayerDef {
    pub process_name: String,
    pub window_title_hint: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ScannerConfig {
    pub known_players: Vec<PlayerDef>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanResult {
    pub player_name: String,
    pub file_path: Option<String>,
    pub window_title: Option<String>,
    pub detected_at_unix: i64,
}

/// The outcome of one process scan.
///
/// `enumerated` is what lets a caller read an empty `players` as "the player
/// closed" rather than "we could not tell". Without it a failed enumeration
/// looks exactly like a player that exited, and the tracker would end a live
/// session on a transient failure.
#[derive(Debug, Clone, Default)]
pub struct PlayerScan {
    /// Known media players found running.
    pub players: Vec<ScanResult>,
    /// Whether the process list was actually read this scan.
    pub enumerated: bool,
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn known_process_names(config: &ScannerConfig) -> Vec<String> {
    config
        .known_players
        .iter()
        .map(|p| p.process_name.to_lowercase())
        .collect()
}

struct EnumState {
    target_pid: u32,
    title: Option<String>,
}

unsafe extern "system" fn enum_window_callback(
    hwnd: HWND,
    lparam: LPARAM,
) -> windows::core::BOOL {
    let state = &mut *(lparam.0 as *mut EnumState);
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut pid as *mut u32));
    if pid == state.target_pid {
        let len = GetWindowTextLengthW(hwnd);
        if len > 0 {
            let mut buf = vec![0u16; (len + 1) as usize];
            let actual = GetWindowTextW(hwnd, &mut buf);
            if actual > 0 {
                let title = String::from_utf16_lossy(&buf[..actual as usize]);
                if !title.is_empty() {
                    state.title = Some(title);
                    return windows::core::BOOL::from(false);
                }
            }
        }
    }
    windows::core::BOOL::from(true)
}

unsafe fn get_process_window_title(target_pid: u32) -> Option<String> {
    let mut state = EnumState {
        target_pid,
        title: None,
    };
    let state_ptr = &mut state as *mut EnumState;
    let _ = EnumWindows(Some(enum_window_callback), LPARAM(state_ptr as isize));
    state.title
}

/// The full command line of the process behind `handle`, which needs only
/// `PROCESS_QUERY_LIMITED_INFORMATION` (Windows 8.1+), so elevated players work.
unsafe fn get_process_command_line(handle: HANDLE) -> Option<String> {
    let mut needed: u32 = 0;
    // The first call fails with the size the buffer needs.
    let _ = NtQueryInformationProcess(
        handle,
        ProcessCommandLineInformation,
        std::ptr::null_mut(),
        0,
        &mut needed,
    );
    if (needed as usize) < std::mem::size_of::<UNICODE_STRING>() {
        return None;
    }
    // u64 elements keep the buffer aligned for the UNICODE_STRING header.
    let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
    let status = NtQueryInformationProcess(
        handle,
        ProcessCommandLineInformation,
        buf.as_mut_ptr().cast(),
        (buf.len() * 8) as u32,
        &mut needed,
    );
    if status.is_err() {
        return None;
    }
    let us = &*(buf.as_ptr() as *const UNICODE_STRING);
    if us.Buffer.is_null() || us.Length == 0 {
        return None;
    }
    // The string's buffer points into `buf`, just past the header.
    let chars = std::slice::from_raw_parts(us.Buffer.0, us.Length as usize / 2);
    Some(String::from_utf16_lossy(chars))
}

/// Split a Windows command line into arguments the way the MSVC runtime does:
/// whitespace separates outside quotes, `2n` backslashes before a quote become
/// `n` and the quote toggles quoting, `2n+1` become `n` and a literal quote,
/// and `""` inside quotes is a literal quote.
pub fn split_command_line(line: &str) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_arg = false;
    let mut quoted = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            ' ' | '\t' if !quoted => {
                if in_arg {
                    args.push(std::mem::take(&mut cur));
                    in_arg = false;
                }
                i += 1;
            }
            '\\' => {
                let start = i;
                while i < chars.len() && chars[i] == '\\' {
                    i += 1;
                }
                let n = i - start;
                in_arg = true;
                if i < chars.len() && chars[i] == '"' {
                    cur.extend(std::iter::repeat_n('\\', n / 2));
                    if n % 2 == 1 {
                        cur.push('"');
                        i += 1;
                    }
                    // Even: leave the quote for the next iteration.
                } else {
                    cur.extend(std::iter::repeat_n('\\', n));
                }
            }
            '"' => {
                in_arg = true;
                if quoted && chars.get(i + 1) == Some(&'"') {
                    cur.push('"');
                    i += 2;
                } else {
                    quoted = !quoted;
                    i += 1;
                }
            }
            _ => {
                in_arg = true;
                cur.push(c);
                i += 1;
            }
        }
    }
    if in_arg {
        args.push(cur);
    }
    args
}

/// The video file a player was opened with, read from its command line, when
/// it can be trusted to be what is on screen now.
///
/// mpv titles its window with the file's embedded title tag when there is one
/// (often just `S01E02-GROUP`), which names no show, so the window title alone
/// cannot identify it. The command line still holds the real path. It is used
/// only when exactly one absolute video path was given, and not when the window
/// title shows a different file or episode: the player has moved on (playlist,
/// autoload, a file dropped in) and the command line is stale.
pub fn media_path_from_command_line(line: &str, window_title: Option<&str>) -> Option<String> {
    let args = split_command_line(line);
    let mut candidates = args.iter().skip(1).filter(|a| {
        !a.starts_with('-')
            && crate::engine::matcher::looks_like_path(a)
            && crate::engine::matcher::extract_video_filename(a).as_deref() == Some(a.trim())
    });
    let path = candidates.next()?.clone();
    if candidates.next().is_some() {
        return None;
    }
    let basename = std::path::Path::new(&path).file_name()?.to_str()?.to_string();
    if let Some(title) = window_title {
        if let Some(shown) = crate::engine::matcher::extract_video_filename(title) {
            if !shown.eq_ignore_ascii_case(&basename) {
                return None;
            }
        }
        let episode = |s: &str| {
            crate::engine::parser::parse_filename(s, None)
                .map(|p| p.episode_number)
                .filter(|e| *e > 0)
        };
        if let (Some(a), Some(b)) = (episode(title), episode(&basename)) {
            if a != b {
                return None;
            }
        }
    }
    Some(path)
}

/// Enumerate process ids with `enum_fn`, which fills the buffer and returns the
/// bytes written (or `None` on failure) the way `EnumProcesses` does. That API
/// cannot say how many processes exist: a completely full buffer may have been
/// truncated, so grow it and ask again until there is room to spare.
pub fn enumerate_pids_with<F>(mut enum_fn: F) -> (Vec<u32>, bool)
where
    F: FnMut(&mut [u32]) -> Option<u32>,
{
    const MAX_SLOTS: usize = 1 << 20;
    let mut slots = 1024usize;
    loop {
        let mut pids = vec![0u32; slots];
        let Some(bytes) = enum_fn(&mut pids) else {
            return (Vec::new(), false);
        };
        let count = (bytes as usize / std::mem::size_of::<u32>()).min(slots);
        if count < slots || slots >= MAX_SLOTS {
            pids.truncate(count);
            return (pids, true);
        }
        slots *= 2;
    }
}

/// Full path of a process's program, in the given format.
///
/// # Safety
/// `handle` must be a valid process handle with limited query rights.
unsafe fn image_path(handle: HANDLE, format: PROCESS_NAME_FORMAT, buf: &mut [u16]) -> Option<String> {
    let mut len = buf.len() as u32;
    QueryFullProcessImageNameW(handle, format, PWSTR(buf.as_mut_ptr()), &mut len).ok()?;
    let len = (len as usize).min(buf.len());
    (len > 0).then(|| String::from_utf16_lossy(&buf[..len]))
}

pub fn scan_active_players(config: &ScannerConfig) -> PlayerScan {
    let known = known_process_names(config);
    if known.is_empty() {
        // Nothing is trackable, so "no players running" is trivially true and
        // safe for a caller to act on.
        return PlayerScan {
            players: vec![],
            enumerated: true,
        };
    }

    let mut results: Vec<ScanResult> = Vec::new();
    let (pids, enumerated) = enumerate_pids_with(|buf| {
        let mut bytes_returned: u32 = 0;
        // SAFETY: the buffer pointer and its byte size describe the same slice.
        let ok = unsafe {
            K32EnumProcesses(
                buf.as_mut_ptr(),
                std::mem::size_of_val(buf) as u32,
                &mut bytes_returned,
            )
        }
        .as_bool();
        ok.then_some(bytes_returned)
    });

    // Reused for every process: the longest possible Win32 path.
    let mut exe_path = vec![0u16; 32_768];
    for &pid in &pids {
        if pid == 0 {
            continue;
        }

        // Limited query rights are enough for the image name and, unlike
        // PROCESS_VM_READ, are granted for elevated processes too, so a player
        // run as administrator is still seen.
        // SAFETY: OpenProcess may fail for system processes; skip on failure.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) };
        let Ok(handle) = handle else {
            continue;
        };

        // The native form ("\Device\HarddiskVolume3\...") ends in the same file
        // name and is far cheaper to ask for than the drive-letter one, which
        // every process on the PC would otherwise be asked for on every scan.
        // SAFETY: handle is a valid process handle opened above.
        if let Some(name) = unsafe { image_path(handle, PROCESS_NAME_NATIVE, &mut exe_path) } {
            let name_lower = name.to_lowercase();
            for player in &config.known_players {
                let process_lower = player.process_name.to_lowercase();
                if name_lower.ends_with(&format!("\\{}", process_lower))
                    || name_lower == process_lower
                {
                    // SAFETY: get_process_window_title uses EnumWindows with a valid PID.
                    let window_title = unsafe { get_process_window_title(pid) };
                    // SAFETY: handle is a valid process handle opened above.
                    let media_path = unsafe { get_process_command_line(handle) }.and_then(|line| {
                        media_path_from_command_line(&line, window_title.as_deref())
                    });

                    // SAFETY: handle is a valid process handle opened above.
                    let own_path = || unsafe { image_path(handle, PROCESS_NAME_WIN32, &mut exe_path) };
                    results.push(ScanResult {
                        player_name: player.process_name.clone(),
                        file_path: media_path.or_else(|| window_title.clone()).or_else(own_path),
                        window_title,
                        detected_at_unix: unix_now(),
                    });
                    break;
                }
            }
        }

        // SAFETY: CloseHandle on a valid handle is always safe.
        unsafe {
            let _ = CloseHandle(handle);
        }
    }

    PlayerScan {
        players: results,
        enumerated,
    }
}
