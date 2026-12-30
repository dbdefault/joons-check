//! Optional desktop companion, started in the same interactive session as
//! Argus. It has no startup registration, network listener or control verbs.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    let mut args = std::env::args_os().skip(1);
    let pid = args.next().and_then(|x| x.to_str()?.parse::<u32>().ok());
    if let (Some(pid), None) = (pid, args.next())
        && pid != 0
        && joons_check::argus::run_session(pid).await.is_ok()
    {
        return std::process::ExitCode::SUCCESS;
    }
    std::process::ExitCode::FAILURE
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("The Argus desktop companion requires Windows.");
    std::process::ExitCode::FAILURE
}
