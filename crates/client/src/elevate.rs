//! Running as administrator: checking for it and relaunching through UAC.

use anyhow::{Context, Result};
use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, w};

/// True when this process runs elevated (administrator, past UAC).
pub fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut e = TOKEN_ELEVATION::default();
        let mut len = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut e as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && e.TokenIsElevated != 0
    }
}

/// Joins arguments into one command line that `CommandLineToArgvW` splits
/// back into the same arguments.
pub fn quote_args(args: &[String]) -> String {
    args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ")
}

fn quote(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t', '"']) {
        return a.to_string();
    }
    let mut out = String::from('"');
    let mut slashes = 0;
    for c in a.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                // Backslashes before a quote are doubled, then the quote escaped.
                out.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
                out.push('"');
                slashes = 0;
                continue;
            }
            _ => {}
        }
        if c != '\\' {
            out.extend(std::iter::repeat_n('\\', slashes));
            slashes = 0;
            out.push(c);
        }
    }
    // Backslashes before the closing quote are doubled.
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}

/// Starts this exe again elevated with `args`; Windows shows the UAC prompt.
/// Ok(true) once the new process started, Ok(false) if the user said No.
pub fn relaunch_elevated(args: &[String]) -> Result<bool> {
    let exe = std::env::current_exe().context("cannot find this exe")?;
    let file = HSTRING::from(exe.as_os_str());
    let params = HSTRING::from(quote_args(args));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: windows::core::PCWSTR(file.as_ptr()),
        lpParameters: windows::core::PCWSTR(params.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    match unsafe { ShellExecuteExW(&mut info) } {
        Ok(()) => {
            if !info.hProcess.is_invalid() {
                unsafe {
                    let _ = CloseHandle(info.hProcess);
                }
            }
            Ok(true)
        }
        Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => Ok(false),
        Err(e) => Err(e).context("could not restart as administrator"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn quote_args_plain() {
        assert_eq!(quote_args(&v(&["--listen", "127.0.0.1:47000"])), "--listen 127.0.0.1:47000");
    }

    #[test]
    fn quote_args_spaces_and_quotes() {
        assert_eq!(quote_args(&v(&["a b", "say \"hi\"", ""])), r#""a b" "say \"hi\"" """#);
    }

    #[test]
    fn quote_args_trailing_backslash() {
        assert_eq!(quote_args(&v(&[r"C:\dir with space\"])), r#""C:\dir with space\\""#);
    }

    #[test]
    fn is_elevated_matches_whoami() {
        let out = std::process::Command::new("whoami").arg("/groups").output().unwrap();
        let high = String::from_utf8_lossy(&out.stdout).contains("S-1-16-12288");
        assert_eq!(is_elevated(), high);
    }
}
