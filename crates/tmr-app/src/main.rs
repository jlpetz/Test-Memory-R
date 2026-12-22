//! tmr.exe (TODO 29): what must run before anything else, the crash hooks, the choice of frontend and the CPU gate, then the frontend. That
//! is the CLI (`tmr_cli`), or in a build with the `gui` feature, the default, the window (`tmr_gui`, TODO 7), which a double-click or
//! `--gui` opens (`launch.rs`). `--gui` and `--cli` are this exe's own: they pick the frontend and are taken out of the arguments before
//! the session sees them. The engine is the `tmr` library.

// As the engine's (src/lib.rs): a `// SAFETY:` on every `unsafe` block, and `expect` for `unwrap()`
#![cfg_attr(not(test), warn(clippy::undocumented_unsafe_blocks, clippy::unwrap_used))]

// A release build is TMR's only as the workspace's `[profile.release]` builds it (TODO 104): fat LTO, one codegen unit, and a panic that
// ends the process, rather than unwinding one worker's thread while the others run on. A package doesn't carry the workspace's profile,
// so `cargo install` would build without it; the panic strategy is the part the code can see. Tests always unwind.
#[cfg(all(not(debug_assertions), not(panic = "abort"), not(test)))]
compile_error!(
    "TMR's release builds abort on a panic and link with fat LTO, which `cargo install` doesn't take from the package. Set the profile \
     first (PowerShell): $env:CARGO_PROFILE_RELEASE_PANIC = \"abort\"; $env:CARGO_PROFILE_RELEASE_LTO = \"true\"; \
     $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = \"1\"; $env:CARGO_PROFILE_RELEASE_DEBUG = \"line-tables-only\". Or take tmr.exe from \
     GitHub Releases."
);

#[cfg(feature = "gui")]
mod fatal_box; // the window's message boxes, the crash box among them (TODO 29 S6)
mod launch; // which frontend a launch runs, and what it does about the console (TODO 29 S6)
mod shell; // the shell a click's help goes to where the window can't open (TODO 121)

use std::process::exit;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(feature = "gui")]
use fatal_box::message_box;
use launch::Mode;
use tmr::frontend::RunStatus;
use windows::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS;

/// Set once the launch is the window's (`launch::decide`). The panic hook and the CPU gate then show their text in a message box as well,
/// and a fatal fault nothing handles has the crash box (`fatal_box`): a double-click gives the window no console to read it on, and one
/// launched from a shell isn't watched there. Never set in a build without the window.
static GUI_MODE: AtomicBool = AtomicBool::new(false);

/// A fatal error's `text` in a message box, in the window's mode only. Blocks the calling thread until it is dismissed.
fn show_fatal(text: &str) {
    if GUI_MODE.load(Ordering::Relaxed) {
        message_box(text);
    }
}

/// A build without the window is never in its mode
#[cfg(not(feature = "gui"))]
fn message_box(_text: &str) {}

/// A fatal fault, as the crash hooks report it: the vectored handler's console lines, and in the window's mode the crash box's text.
struct Fault {
    label: &'static str,
    code: i32,
    ip: usize,
    /// From the module base (works regardless of ASLR)
    rva: usize,
    module_base: usize,
    /// For an access violation, its access type and target address
    access: Option<(&'static str, usize)>,
}

impl Fault {
    /// The fault `info` holds, when it is one the hooks report: an access violation, an illegal instruction, a stack overflow or a stack
    /// buffer overrun. `None` for the rest (a debugger's breakpoint and the like), and for a null pointer.
    ///
    /// # Safety
    /// `info` is null or the exception pointers Windows passed the handler.
    unsafe fn of(info: *const EXCEPTION_POINTERS) -> Option<Fault> {
        use windows::Win32::Foundation::{
            EXCEPTION_ACCESS_VIOLATION, STATUS_ILLEGAL_INSTRUCTION, STATUS_STACK_BUFFER_OVERRUN, STATUS_STACK_OVERFLOW,
        };

        if info.is_null() {
            return None;
        }
        // SAFETY: not null (checked above), so by the contract the exception pointers Windows passed the handler, valid while it runs
        let ptrs = unsafe { &*info };
        if ptrs.ExceptionRecord.is_null() {
            return None;
        }
        // SAFETY: not null (checked above), and the exception pointers point at the fault's record
        let record = unsafe { &*ptrs.ExceptionRecord };

        let code = record.ExceptionCode;
        let ip = record.ExceptionAddress as usize;

        // Only fatal exceptions — let debugger breakpoints etc. pass through
        let label = if code == EXCEPTION_ACCESS_VIOLATION {
            "ACCESS_VIOLATION"
        } else if code == STATUS_ILLEGAL_INSTRUCTION {
            "ILLEGAL_INSTRUCTION"
        } else if code == STATUS_STACK_OVERFLOW {
            "STACK_OVERFLOW"
        } else if code == STATUS_STACK_BUFFER_OVERRUN {
            "STACK_BUFFER_OVERRUN"
        } else {
            return None; // Not our problem
        };

        // Compute RVA from module base (works regardless of ASLR)
        // SAFETY: with no name it returns the exe's own module; nothing is passed or kept
        let module_base = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleA(None).map(|h| h.0 as usize).unwrap_or(0) };
        let rva = if module_base > 0 && ip >= module_base { ip - module_base } else { ip };

        // For access violations, ExceptionInformation[0] = access type, [1] = target address
        let access = (code == EXCEPTION_ACCESS_VIOLATION && record.NumberParameters >= 2).then(|| {
            let access_type = match record.ExceptionInformation[0] {
                0 => "READ from",
                1 => "WRITE to",
                8 => "DEP violation at",
                _ => "UNKNOWN access at",
            };
            (access_type, record.ExceptionInformation[1])
        });
        Some(Fault { label, code: code.0, ip, rva, module_base, access })
    }
}

/// Vectored Exception Handler — catches hardware crashes (access violations, illegal instructions, stack overflows) that Rust's panic
/// handler cannot see.
/// Logs the faulting instruction, target address, and access type before the process dies. It allocates nothing, which a fault in the heap
/// may need. It runs first-chance, so it also prints for a fault that a DLL then handles itself; the window's crash box shows only a fault
/// nothing handles (`fatal_box`).
unsafe extern "system" fn crash_exception_handler(info: *mut EXCEPTION_POINTERS) -> i32 {
    // SAFETY: Windows passes a vectored handler the fault's exception pointers
    let Some(fault) = (unsafe { Fault::of(info) }) else {
        return 0; // EXCEPTION_CONTINUE_SEARCH: not our problem — pass to next handler
    };
    eprintln!("\n!!! FATAL: {} (0x{:08X}) at IP={:#x} (RVA={:#x})", fault.label, fault.code, fault.ip, fault.rva);
    if let Some((access_type, target_addr)) = fault.access {
        eprintln!("!!!   {} address {:#x}", access_type, target_addr);
    }
    eprintln!("!!! Module base: {:#x}", fault.module_base);

    // Return EXCEPTION_CONTINUE_SEARCH (0) — let the default handler terminate the process after we've logged. Using 1
    // (EXCEPTION_CONTINUE_EXECUTION) would loop forever.
    0
}

/// Stops here, with the reason on the console and in a box, when the CPU lacks a feature TMR is built for (`tmr::cpu_check`): rather than
/// an illegal-instruction fault mid-test. In the window's mode the box is `fatal_box::ascii_box`, which a CPU with AVX but not AVX2 or BMI2
/// can run, not `show_fatal`'s (the module doc of `cpu_check`).
fn require_cpu_features() {
    if let Some(refusal) = tmr::cpu_check::refusal() {
        let text = format!("FATAL: {refusal}");
        eprintln!("{text}");
        #[cfg(feature = "gui")]
        if GUI_MODE.load(Ordering::Relaxed) {
            fatal_box::ascii_box(&text);
        }
        exit(RunStatus::NotRun.exit_code());
    }
}

/// An elevated helper's question, in a box. A build without the window has no box: No.
fn ask(question: &str) -> bool {
    #[cfg(feature = "gui")]
    return fatal_box::ask(question);
    #[cfg(not(feature = "gui"))]
    {
        eprintln!("{question}");
        false
    }
}

/// An elevated helper's failure, which nobody would see on a console it hasn't got
fn report(error: &str) {
    eprintln!("{error}");
    #[cfg(feature = "gui")]
    fatal_box::message_box(error);
}

/// An elevated window that other accounts' access to a location would stop asks instead (`tmr::home::waivable_startup_refusal`). Yes
/// uses those locations for this launch and saves the account's switch for later ones. No, the default, exits, as the error box would.
/// Only the elevated desktop's user can answer: Windows keeps the input of programs without administrator rights out of this box.
#[cfg(feature = "gui")]
fn allow_unprotected_if_asked() {
    let Some(refusal) = tmr::home::waivable_startup_refusal() else { return };
    if !fatal_box::ask(&format!("{refusal}\n\n{}", tmr::home::UNPROTECTED_QUESTION)) {
        eprintln!("{refusal}");
        exit(RunStatus::NotRun.exit_code());
    }
    // The window reports a home that still can't open; the switch's failure only means the next start asks again
    if let Err(e) = tmr::home::allow_unprotected_and_remember() {
        eprintln!("{e}");
        fatal_box::message_box(&e);
    }
}

fn main() {
    // --- Crash handling: install BEFORE anything else ---

    // 1. Rust panic hook — ensures panic messages reach stderr + log before abort
    std::panic::set_hook(Box::new(|info| {
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            s.to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "unknown panic".to_string()
        };
        let location =
            info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())).unwrap_or_else(|| "unknown location".to_string());
        let text = format!("PANIC at {}: {}", location, msg);
        eprintln!("\n!!! {text}");
        log::error!("{text}");
        show_fatal(&text);
    }));

    // 2. Windows VEH — catches hardware exceptions (segfaults, illegal instructions)
    // SAFETY: the handler is an `extern "system"` fn of the signature the API takes, and lives as long as the process; it is never removed,
    // so the handle returned isn't kept
    unsafe {
        windows::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler(
            1, // first=1: our handler runs BEFORE any other handlers
            Some(crash_exception_handler),
        );
    }

    // 3. The frontend, decided before anything prints, so the CPU gate below knows whether to show its text in a message box as well, and
    //    has a console to print it on when the CLI needs one opened. In the window's mode the crash box's thread starts now (`fatal_box`).
    let mut args: Vec<String> = std::env::args().collect();
    // The elevated processes a standard TMR starts: the companion helper, and Settings' check of Allow unprotected locations. Each asks
    // its administrator in a box of its own (`ask`); the standard process never answers for it.
    if args.get(1).is_some_and(|arg| arg == "--tmr-companion-helper") {
        require_cpu_features();
        match tmr::companion_startup::helper_main(&args[1..], &ask) {
            Some(0) => return,
            code => exit(code.unwrap_or(RunStatus::NotRun.exit_code())),
        }
    }
    if args.get(1).is_some_and(|arg| arg == tmr::home::UNPROTECTED_SWITCH_MODE) {
        require_cpu_features();
        exit(tmr::home::unprotected_switch_main(&ask, &report));
    }
    // The process's own, before the frontend is picked, so it never makes a launch a command line: a shortcut's `tmr.exe
    // --allow-unprotected` opens the window. The helper above never takes it, as a standard process gives it its arguments.
    tmr::home::take_unprotected_flag(&mut args);
    let asked = launch::take_mode(&mut args);
    let launch = launch::decide(&launch::probe(asked, args.len() > 1));
    if launch.refused {
        // `--gui` asked for a window that can't open: nothing runs. Why, on the console and in a box: a shortcut's or Win+R's launch has
        // only the console Windows opened for it, which closes as tmr.exe exits, before it can be read (the window's own failure to open
        // shows a box too). A build without the window has no box.
        let text = launch.message().expect("a refused launch says why");
        eprintln!("{text}");
        // The ANSI box, as the CPU gate's: this comes before the gate (`fatal_box::ascii_box`), and the text is ASCII
        #[cfg(feature = "gui")]
        fatal_box::ascii_box(&text);
        exit(RunStatus::NotRun.exit_code());
    }
    GUI_MODE.store(launch.mode == Mode::Gui, Ordering::Relaxed);
    if launch.alloc_console {
        launch::alloc_console();
    }

    // 4. CPU capability gate — TMR is built for x86-64-v3 (AVX2) and requires CLFLUSHOPT (not part of any psABI level, so the compiler
    //    baseline can't guarantee it). Reject unsupported CPUs cleanly here rather than letting them #UD-fault mid-test. Before the crash
    //    box arms: its UTF-16 caption takes BMI2 code, which the CPUs refused for AVX2 lack (`tmr::cpu_check`'s module doc).
    require_cpu_features();
    #[cfg(feature = "gui")]
    if launch.mode == Mode::Gui {
        fatal_box::arm();
    }

    // A click's help where the window can't open goes to a shell that stays (TODO 121): a new Windows Terminal window, when it's
    // installed and there is a PowerShell, which shows the help itself. After the gate, which this code may not run without.
    let ordinary_handoff = launch.hand_over && matches!(tmr::home::elevation(), Ok(false));
    let exe = ordinary_handoff.then(std::env::current_exe).and_then(Result::ok);
    let shell = exe.as_ref().map(|_| shell::newest_shell());
    if let (Some(exe), Some(shell::Shell::PowerShell(powershell))) = (&exe, &shell)
        && let Some(wt) = shell::windows_terminal()
        && shell::open_terminal(&wt, powershell, exe).is_ok()
    {
        exit(RunStatus::Passed.exit_code());
    }

    // The console Windows opened for the window is left only now, so the gate's text above was on it
    if launch.free_console {
        launch::free_console();
    }
    if let Some(note) = launch.message() {
        eprintln!("{note}");
    }

    // The window shows the session, its setup and its run, and its log records go to the log file, the warnings and errors to the window
    // too (tmr_gui's logger)
    #[cfg(feature = "gui")]
    if launch.mode == Mode::Gui {
        allow_unprotected_if_asked();
        let closed = tmr_gui::main(args, include_bytes!("../tmr.ico"));
        tmr::companion_startup::shutdown();
        if let Some(error) = &closed.error {
            eprintln!("{error}");
            show_fatal(error);
        }
        tmr::session::drain_notifications();
        exit(closed.exit_code);
    }

    let status = tmr_cli::main(args);
    tmr::companion_startup::shutdown();
    tmr::session::drain_notifications();
    // Otherwise this console: the shell takes it over, after the help, as tmr.exe exits
    if let (Some(exe), Some(shell)) = (&exe, &shell)
        && let Err(e) = shell::stay(shell, exe)
    {
        eprintln!("The shell didn't start ({e}): open a console and type tmr, or tmr plan=stability for a run");
    }
    exit(status);
}
