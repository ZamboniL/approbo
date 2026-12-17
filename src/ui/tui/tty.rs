// SPDX-License-Identifier: GPL-3.0-or-later
//! Owning the terminal: raw mode and the alternate screen on the terminal itself
//! (/dev/tty, or the Windows console), and handing it to $EDITOR for a while.

use crossterm::event::{
    DisableMouseCapture, EnableMouseCapture, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use crossterm::{cursor, execute, terminal};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use std::fs::File;
use std::io::IsTerminal;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

static PANIC_HOOK_ONCE: Once = Once::new();
static KBD_ENHANCED: AtomicBool = AtomicBool::new(false);

pub(super) type Term = Terminal<CrosstermBackend<File>>;

/// The terminal itself, even when stdin or stdout are redirected: its input side,
/// or its output side when `write`.
fn terminal_file(write: bool) -> std::io::Result<File> {
    let path = match (cfg!(windows), write) {
        (false, _) => "/dev/tty",
        (true, false) => "CONIN$",
        (true, true) => "CONOUT$",
    };
    File::options().read(true).write(write).open(path)
}

pub(super) struct Tty {
    pub term: Term,
    kbd: bool,
    /// The console's code page before we switched it to UTF-8 (Windows), to put back.
    codepage: Option<u32>,
}

impl Tty {
    /// Open the terminal, `/dev/tty` where there is one.
    pub fn open() -> Result<Tty, String> {
        let mut t = Tty {
            term: Self::new_term().map_err(|e| format!("no terminal available: {e}"))?,
            kbd: false,
            codepage: None,
        };
        t.enter()
            .map_err(|e| format!("could not set up the terminal: {e}"))?;
        Ok(t)
    }

    fn new_term() -> std::io::Result<Term> {
        Terminal::new(CrosstermBackend::new(terminal_file(true)?))
    }

    /// Switch to raw mode and the alternate screen, with the mouse on.
    pub fn enter(&mut self) -> std::io::Result<()> {
        self.codepage = console::use_utf8();
        terminal::enable_raw_mode()?;
        execute!(
            self.term.backend_mut(),
            terminal::EnterAlternateScreen,
            EnableMouseCapture,
            terminal::Clear(terminal::ClearType::All)
        )?;
        // Lets us tell Ctrl+Enter from Enter, where the terminal supports it. crossterm
        // sends the query to stdout, so only ask when stdout is the terminal.
        let want_kbd = std::io::stdout().is_terminal()
            && matches!(terminal::supports_keyboard_enhancement(), Ok(true));
        if want_kbd {
            execute!(
                self.term.backend_mut(),
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            )?;
            self.kbd = true;
            KBD_ENHANCED.store(true, Ordering::SeqCst);
        }
        // A fresh Terminal redraws everything on the next frame. (Terminal::clear would
        // ask the terminal for the cursor position, again through stdout.)
        self.term = Self::new_term()?;
        Ok(())
    }

    /// Put the terminal back the way it was.
    pub fn leave(&mut self) {
        self.kbd = self.kbd && KBD_ENHANCED.swap(false, Ordering::SeqCst);
        leave_writer(self.term.backend_mut(), &mut self.kbd);
        let _ = terminal::disable_raw_mode();
        if let Some(cp) = self.codepage.take() {
            console::restore(cp);
        }
    }
}

/// Write the terminal-restore escape sequences to `out`, clearing `*kbd` so
/// `PopKeyboardEnhancementFlags` is never emitted twice without a matching push.
fn leave_writer(out: &mut impl std::io::Write, kbd: &mut bool) {
    if std::mem::take(kbd) {
        let _ = execute!(out, PopKeyboardEnhancementFlags);
    }
    let _ = execute!(
        out,
        DisableMouseCapture,
        terminal::LeaveAlternateScreen,
        cursor::Show
    );
}

impl Drop for Tty {
    fn drop(&mut self) {
        self.leave();
    }
}

fn restore_on_panic(out: &mut impl std::io::Write, kbd_flag: &AtomicBool) {
    let mut kbd = kbd_flag.swap(false, Ordering::SeqCst);
    leave_writer(out, &mut kbd);
}

fn install_panic_hook_once(once: &Once, register: impl FnOnce()) {
    once.call_once(register);
}

/// Restore the terminal before a panic message is printed, or it's lost.
pub(super) fn install_panic_hook() {
    install_panic_hook_once(&PANIC_HOOK_ONCE, || {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if let Ok(mut tty) = terminal_file(true) {
                restore_on_panic(&mut tty, &KBD_ENHANCED);
            }
            let _ = terminal::disable_raw_mode();
            prev(info);
        }));
    });
}

/// Result of running an external editor while the TUI is suspended.
pub(super) struct EditorRun<T> {
    pub result: Result<T, String>,
    /// Set if restoring raw mode / alternate screen failed after the editor exited.
    pub tty_err: Option<String>,
}

/// Edit `text` in $VISUAL / $EDITOR (default vi, or notepad on Windows). An error if
/// the editor failed.
pub(super) fn run_editor(tty: &mut Tty, text: &str, ext: &str) -> EditorRun<String> {
    let ext = if ext.is_empty() { "txt" } else { ext };
    let mut tmp = match tempfile::Builder::new()
        .prefix("verdict-")
        .suffix(&format!(".{ext}"))
        .tempfile()
    {
        Ok(t) => t,
        Err(e) => {
            return EditorRun {
                result: Err(format!("temp file: {e}")),
                tty_err: None,
            };
        }
    };
    if let Err(e) = std::io::Write::write_all(&mut tmp, text.as_bytes()) {
        return EditorRun {
            result: Err(format!("{}: {e}", tmp.path().display())),
            tty_err: None,
        };
    }
    // Close the handle before launching the editor (Windows editors can't overwrite open handles).
    let path = tmp.into_temp_path();
    let fail = |e: std::io::Error| format!("{}: {e}", path.display());
    let editor = ["VISUAL", "EDITOR"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.trim().is_empty())
        .unwrap_or_else(|| if cfg!(windows) { "notepad" } else { "vi" }.into());
    tty.leave();
    let status = (|| {
        editor_command(&editor, &path)
            .stdin(terminal_file(false)?)
            .stdout(terminal_file(true)?)
            .stderr(terminal_file(true)?)
            .status()
    })();
    let tty_err = tty
        .enter()
        .err()
        .map(|e| format!("could not restore the terminal: {e}"));
    let out = std::fs::read_to_string(&path);
    let result = match status {
        Ok(s) if s.success() => out.map_err(fail),
        Ok(s) => Err(format!("{editor} exited with {s}")),
        Err(e) => Err(format!("could not run {editor}: {e}")),
    };
    EditorRun { result, tty_err }
}

/// Open a source file at `file:line` in a terminal editor, suspending the TUI until it exits.
pub(super) fn run_editor_plan(tty: &mut Tty, plan: &crate::nav::EditorPlan) -> EditorRun<()> {
    tty.leave();
    let status = (|| {
        std::process::Command::new(&plan.program)
            .args(&plan.args)
            .stdin(terminal_file(false)?)
            .stdout(terminal_file(true)?)
            .stderr(terminal_file(true)?)
            .status()
    })();
    let tty_err = tty
        .enter()
        .err()
        .map(|e| format!("could not restore the terminal: {e}"));
    let result = match status {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("{} exited with {s}", plan.name)),
        Err(e) => Err(format!("could not run {}: {e}", plan.name)),
    };
    EditorRun { result, tty_err }
}

/// `editor` on `path`, through the shell so the editor may carry arguments
/// ("code --wait"), as git allows.
#[cfg(not(windows))]
fn editor_command(editor: &str, path: &std::path::Path) -> std::process::Command {
    let mut c = std::process::Command::new("sh");
    c.arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("sh")
        .arg(path);
    c
}

/// Format the raw command argument for `cmd /S /C` on Windows.
///
/// With `/S /C`, `cmd.exe` deterministically strips only the outer pair of `"`
/// characters, preserving any quotes inside `editor` (e.g. `"C:\Program Files\...\code.cmd" --wait`)
/// as well as the quotes around `path`.
#[cfg(any(windows, test))]
fn windows_editor_raw_arg(editor: &str, path: &std::path::Path) -> String {
    format!("\"{editor} \"{}\"\"", path.display())
}

/// `editor` on `path`, through cmd so the editor may carry arguments. The temp
/// file's path is ours and quoted; the editor comes from the reviewer's own setting.
#[cfg(windows)]
fn editor_command(editor: &str, path: &std::path::Path) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut c = std::process::Command::new("cmd");
    c.args(["/S", "/C"])
        .raw_arg(windows_editor_raw_arg(editor, path));
    c
}

/// The Windows console shows the bytes it's sent in its code page (437, 1252, ...),
/// and ours are UTF-8: box-drawing characters would come out as mojibake and push
/// the rest of the row out of place.
#[cfg(windows)]
mod console {
    use windows_sys::Win32::System::Console::{GetConsoleOutputCP, SetConsoleOutputCP};

    const UTF8: u32 = 65001;

    /// Switch the console to UTF-8; the code page it had, to restore, if it changed.
    pub fn use_utf8() -> Option<u32> {
        // SAFETY: plain Win32 calls with no pointers; they fail harmlessly when
        // there's no console.
        let old = unsafe { GetConsoleOutputCP() };
        (old != 0 && old != UTF8 && unsafe { SetConsoleOutputCP(UTF8) } != 0).then_some(old)
    }

    /// Put the console back on `code_page`.
    pub fn restore(code_page: u32) {
        // SAFETY: as above.
        unsafe { SetConsoleOutputCP(code_page) };
    }
}

/// Terminals elsewhere take UTF-8 as it is.
#[cfg(not(windows))]
mod console {
    /// Nothing to switch: the terminal takes UTF-8.
    pub fn use_utf8() -> Option<u32> {
        None
    }

    /// Nothing to restore.
    pub fn restore(_: u32) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn windows_editor_raw_arg_preserves_quoted_editor_path() {
        let path = Path::new(r"C:\tmp\verdict-1.md");
        assert_eq!(
            windows_editor_raw_arg(r#""C:\Program Files\VS Code\code.cmd" --wait"#, path),
            r#"""C:\Program Files\VS Code\code.cmd" --wait "C:\tmp\verdict-1.md"""#
        );
        assert_eq!(
            windows_editor_raw_arg("notepad", path),
            r#""notepad "C:\tmp\verdict-1.md"""#
        );
    }

    #[test]
    fn leave_writer_clears_kbd_and_does_not_double_pop() {
        let mut pop_seq = Vec::new();
        // Legacy Windows consoles without VT support return Unsupported here;
        // `leave_writer` ignores that error and still clears `kbd`.
        let pop_s = match execute!(&mut pop_seq, PopKeyboardEnhancementFlags) {
            Ok(()) => Some(String::from_utf8(pop_seq).unwrap()),
            Err(e) if e.kind() == std::io::ErrorKind::Unsupported => None,
            Err(e) => panic!("unexpected PopKeyboardEnhancementFlags error: {e}"),
        };

        let mut kbd = true;
        let mut first = Vec::new();
        leave_writer(&mut first, &mut kbd);
        assert!(!kbd);
        if let Some(ref pop_s) = pop_s {
            let first_s = String::from_utf8_lossy(&first);
            assert!(
                first_s.contains(pop_s),
                "expected PopKeyboardEnhancementFlags ({pop_s:?}) on first leave: {first_s:?}"
            );
        }

        let mut second = Vec::new();
        leave_writer(&mut second, &mut kbd);
        assert!(!kbd);
        if let Some(ref pop_s) = pop_s {
            let second_s = String::from_utf8_lossy(&second);
            assert!(
                !second_s.contains(pop_s),
                "PopKeyboardEnhancementFlags emitted twice: {second_s:?}"
            );
        }
    }

    #[test]
    fn install_panic_hook_does_not_nest_on_repeated_calls() {
        let once = Once::new();
        let mut installs = 0usize;
        for _ in 0..3 {
            install_panic_hook_once(&once, || installs += 1);
        }
        assert_eq!(installs, 1);

        install_panic_hook();
        install_panic_hook();
        assert!(PANIC_HOOK_ONCE.is_completed());
    }

    #[test]
    fn restore_on_panic_emits_pop_keyboard_enhancement_once_when_active() {
        let mut pop_seq = Vec::new();
        let pop_s = match execute!(&mut pop_seq, PopKeyboardEnhancementFlags) {
            Ok(()) => Some(String::from_utf8(pop_seq).unwrap()),
            Err(e) if e.kind() == std::io::ErrorKind::Unsupported => None,
            Err(e) => panic!("unexpected PopKeyboardEnhancementFlags error: {e}"),
        };

        let kbd_flag = AtomicBool::new(true);
        let mut first = Vec::new();
        restore_on_panic(&mut first, &kbd_flag);
        assert!(!kbd_flag.load(Ordering::SeqCst));
        if let Some(ref pop_s) = pop_s {
            let first_s = String::from_utf8_lossy(&first);
            assert!(
                first_s.contains(pop_s),
                "expected PopKeyboardEnhancementFlags ({pop_s:?}) on panic restore: {first_s:?}"
            );
        }

        let mut second = Vec::new();
        restore_on_panic(&mut second, &kbd_flag);
        if let Some(ref pop_s) = pop_s {
            let second_s = String::from_utf8_lossy(&second);
            assert!(
                !second_s.contains(pop_s),
                "PopKeyboardEnhancementFlags emitted twice on panic restore: {second_s:?}"
            );
        }
    }
}
