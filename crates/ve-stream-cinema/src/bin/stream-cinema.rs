//! Stream Cinema's local worker, owned by the Kodi service.
use std::{env, io, path::PathBuf, process::ExitCode};

fn main() -> ExitCode {
    // The local service reports errors as codes only. No user data, URLs,
    // third-party error descriptions or backtraces belong in Kodi's logs.
    std::panic::set_hook(Box::new(|_| {}));
    let mut paths = env::args_os().skip(1).map(PathBuf::from);
    let Some(dir) = paths.next() else {
        return ExitCode::FAILURE;
    };
    let legacy = paths.next();
    if !dir.is_absolute()
        || legacy.as_ref().is_some_and(|p| !p.is_absolute())
        || paths.next().is_some()
    {
        return ExitCode::FAILURE;
    }
    match ve_stream_cinema::serve(
        &dir,
        legacy.as_deref(),
        io::stdin().lock(),
        io::stdout().lock(),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}
