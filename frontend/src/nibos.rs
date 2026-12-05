//! started by a launcher that keeps a game's saves in a folder of its own,
//! nibOS's DSlot: pocket-native --saves <dir> <game folder>/game.3ds
//!
//! what scripts/device/run.sh sets up around the engine on the other
//! systems is done here, in the process the launcher started, so that it
//! has one process to wait for and to stop: the game's folder is where its
//! ROM is, with title.so, vertex/ and sysdata/ as the kit leaves them, and
//! everything the game writes (saves, settings, shader lists, log.txt) goes
//! into the saves folder. SIGTERM ends the game as the menu's Quit does,
//! and the menu's Reset starts this program again in place.

use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// the command line this process was started with, for Reset.
static COMMAND: OnceLock<Vec<CString>> = OnceLock::new();

/// where nibOS's package keeps the titles' profiles.
const TITLES: &str = "/usr/share/pocket-native/titles";

fn default(name: &str, value: impl AsRef<std::ffi::OsStr>) {
    if std::env::var_os(name).is_none() {
        std::env::set_var(name, value);
    }
}

extern "C" fn on_quit(_signal: libc::c_int) {
    crate::input::QUIT.store(true, std::sync::atomic::Ordering::Relaxed);
}

fn before_exit(code: i32) {
    if code != crate::RESET {
        return;
    }
    let (Some(command), Ok(program)) = (COMMAND.get(), std::env::current_exe()) else { return };
    let Ok(program) = CString::new(program.into_os_string().into_encoded_bytes()) else { return };
    let mut words: Vec<*const libc::c_char> = command.iter().map(|word| word.as_ptr()).collect();
    words.push(std::ptr::null());
    // SAFETY: the words are NUL-terminated and the list ends with a null;
    // execv only returns when it failed, and the process then exits with 3
    unsafe {
        libc::execv(program.as_ptr(), words.as_ptr());
    }
}

/// takes `--saves <dir>` out of the arguments when it is there and sets the
/// engine up for the game in the ROM's folder. Called before anything else
/// runs, while this is the only thread.
pub fn take(args: &mut Vec<String>) {
    let Some(at) = args.iter().position(|arg| arg == "--saves") else { return };
    if at + 1 >= args.len() {
        eprintln!("--saves needs a folder");
        std::process::exit(2);
    }
    let _ = COMMAND.set(std::env::args().filter_map(|word| CString::new(word).ok()).collect());
    let saves = PathBuf::from(args.remove(at + 1));
    args.remove(at);
    let Some(rom) = args.first().and_then(|rom| std::fs::canonicalize(rom).ok()) else {
        eprintln!("usage: pocket-native --saves <dir> <rom>");
        std::process::exit(2);
    };
    let game = rom.parent().map(Path::to_path_buf).unwrap_or_default();
    args[0] = rom.to_string_lossy().into_owned();
    let _ = std::fs::create_dir_all(&saves);
    let saves = std::fs::canonicalize(&saves).unwrap_or(saves);

    default("ZAKURO_KMS", "1");
    default("ZAKURO_FAST", "1");
    // The kit's list of every shader the game may ask for is not built before it starts
    // where memory is short: the programs built from it stay in the driver's memory, about
    // 2 MiB each, and Kirby: Triple Deluxe's 1735 filled the RG DS Plus's 1 GiB a third of
    // the way in, which froze it. The game builds what it shows, as it shows it.
    if memory_mib().is_some_and(|mib| mib < 2048) {
        default("ZAKURO_NO_PRECACHE", "1");
    }
    watch_memory();
    default("ZAKURO_DATA", &saves);
    default("ZAKURO_SHADER_MANIFEST", saves.join("shaders.txt"));
    default("POCKET_NATIVE_LOG", saves.join("log.txt"));
    let library = game.join("title.so");
    if library.exists() {
        default("ZAKURO_RECOMPILED", library);
    }
    let vertex = game.join("vertex/vertex.txt");
    if vertex.exists() {
        default("ZAKURO_VERTEX_LIST", vertex);
    }
    if Path::new(TITLES).is_dir() {
        default("POCKET_NATIVE_TITLES", TITLES);
    }
    // draws to leave out besides the game's options
    if let Ok(drops) = std::fs::read_to_string(saves.join("drops.txt")) {
        default("ZAKURO_DROP_DRAWS", drops.trim());
    }
    // sysdata/ is read from where the game is
    let _ = std::env::set_current_dir(&game);

    // SAFETY: the handler only stores into an atomic
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_quit as *const () as usize;
        action.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut action.sa_mask);
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
    let _ = crate::BEFORE_EXIT.set(before_exit);
}

/// The device's memory, in MiB.
fn memory_mib() -> Option<u64> {
    meminfo("MemTotal:")
}

/// A line of /proc/meminfo, in MiB.
fn meminfo(name: &str) -> Option<u64> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = info.lines().find(|line| line.starts_with(name))?;
    Some(line.split_whitespace().nth(1)?.parse::<u64>().ok()? / 1024)
}

/// The least memory left, in MiB, a game goes on with.
const FLOOR_MIB: u64 = 100;

/// Stops the game, saving as it does when the shelf asks, once the device has almost no
/// memory left: the programs a game builds stay in the driver's memory, and a device out of
/// memory doesn't end the game, it stops answering. Looked at once a second.
fn watch_memory() {
    let watch = || loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
        if let Some(left) = meminfo("MemAvailable:").filter(|&mib| mib < FLOOR_MIB) {
            log::error!("{left} MiB of memory left, under {FLOOR_MIB}: stopping the game before the device does");
            crate::input::QUIT.store(true, std::sync::atomic::Ordering::Relaxed);
            return;
        }
    };
    let _ = std::thread::Builder::new().name("memory".into()).spawn(watch);
}
