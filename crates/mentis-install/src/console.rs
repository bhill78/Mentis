//! Asking the person at the console for a secret, without echoing it (Python's `getpass`).

use std::io::{BufRead, IsTerminal, Write};

/// Writes `prompt` to standard error and reads one line. At a terminal the line is not echoed;
/// from a pipe it is read as it comes. `None` at end of input.
pub fn secret(prompt: &str) -> Option<String> {
    let mut error = std::io::stderr();
    let _ = write!(error, "{prompt}");
    let _ = error.flush();
    let input = std::io::stdin();
    let quiet = input.is_terminal().then(echo::Off::now).flatten();
    let mut line = String::new();
    let read = input.lock().read_line(&mut line);
    if quiet.is_some() {
        drop(quiet);
        let _ = writeln!(error);
    }
    match read {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line.trim_end_matches(['\r', '\n']).to_owned()),
    }
}

#[cfg(unix)]
mod echo {
    /// Echo is off until this is dropped.
    pub struct Off(libc::termios);

    impl Off {
        pub fn now() -> Option<Self> {
            // SAFETY: `termios` is plain data that `tcgetattr` fills before it is read.
            unsafe {
                let mut held: libc::termios = std::mem::zeroed();
                if libc::tcgetattr(libc::STDIN_FILENO, &mut held) != 0 {
                    return None;
                }
                let mut quiet = held;
                quiet.c_lflag &= !libc::ECHO;
                (libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &quiet) == 0)
                    .then_some(Self(held))
            }
        }
    }

    impl Drop for Off {
        fn drop(&mut self) {
            // SAFETY: restores the settings `tcgetattr` returned for this descriptor.
            unsafe {
                libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &self.0);
            }
        }
    }
}

#[cfg(windows)]
mod echo {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Console::{
        ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
    };

    /// Echo is off until this is dropped.
    pub struct Off(HANDLE, u32);

    impl Off {
        pub fn now() -> Option<Self> {
            // SAFETY: the standard input handle is the process's own, and `mode` outlives the call.
            unsafe {
                let input = GetStdHandle(STD_INPUT_HANDLE);
                let mut mode = 0;
                if GetConsoleMode(input, &mut mode) == 0
                    || SetConsoleMode(input, mode & !ENABLE_ECHO_INPUT) == 0
                {
                    return None;
                }
                Some(Self(input, mode))
            }
        }
    }

    impl Drop for Off {
        fn drop(&mut self) {
            // SAFETY: restores the mode `GetConsoleMode` returned for this handle.
            unsafe {
                SetConsoleMode(self.0, self.1);
            }
        }
    }
}
