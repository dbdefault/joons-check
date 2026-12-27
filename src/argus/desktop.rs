//! Private aggregate endpoints are outbound only. Detailed reads use
//! a separate channel with restricted data writes and mutual image checks.
//! The Argus pipe is never opened, proxied or reconfigured by this code.
mod detail;
use super::{Data, ErrorCode, Reading, View, bridge, report};
pub(super) use detail::read as detail;
use std::ffi::{OsString, c_void};
use std::io;
use std::os::windows::{
    ffi::OsStringExt,
    io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use windows_sys::Win32::{
    Foundation::{LocalFree, WAIT_OBJECT_0},
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        SECURITY_ATTRIBUTES,
    },
    Storage::FileSystem::SECURITY_ANONYMOUS,
    System::{
        Pipes::GetNamedPipeServerProcessId,
        RemoteDesktop::ProcessIdToSessionId,
        Threading::{
            INFINITE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            QueryFullProcessImageNameW, WaitForSingleObject,
        },
    },
};

const MAX_BYTES: usize = 16 * 1024;
const VIEWS: [View; 5] = [
    View::Overview,
    View::Hour,
    View::Day,
    View::Week,
    View::Month,
];

fn endpoint(view: View) -> &'static str {
    match view {
        View::Overview => r"\\.\pipe\JOONS.Check.Argus.v1.Overview",
        View::Hour => r"\\.\pipe\JOONS.Check.Argus.v1.Hour",
        View::Day => r"\\.\pipe\JOONS.Check.Argus.v1.Day",
        View::Week => r"\\.\pipe\JOONS.Check.Argus.v1.Week",
        View::Month => r"\\.\pipe\JOONS.Check.Argus.v1.Month",
    }
}

fn installed_app() -> io::Result<PathBuf> {
    let dir = std::env::var_os("ProgramFiles").ok_or(io::ErrorKind::NotFound)?;
    let path = PathBuf::from(dir).join("Argus").join("argus.exe");
    if !path.is_absolute() || !path.is_file() {
        return Err(io::ErrorKind::NotFound.into());
    }
    Ok(path)
}

fn session(pid: u32) -> io::Result<u32> {
    let mut id = 0;
    // SAFETY: id is writable and remains alive for the synchronous API call.
    if unsafe { ProcessIdToSessionId(pid, &mut id) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(id)
}

/// Query the desktop companion's own account only. The value is used to
/// select one protected Argus runtime directory, never logged or exported.
fn current_account() -> io::Result<String> {
    use windows_sys::Win32::{
        Security::{
            Authorization::ConvertSidToStringSidW, GetTokenInformation, SECURITY_MAX_SID_SIZE,
            TOKEN_QUERY, TOKEN_USER, TokenUser,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };
    #[repr(C)]
    struct Owner {
        info: TOKEN_USER,
        _sid_bytes: [u8; SECURITY_MAX_SID_SIZE as usize],
    }
    let mut raw = std::ptr::null_mut();
    // SAFETY: the caller owns the returned handle. Query its own identity.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the token handle is valid and this is its sole owner.
    let token = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut data = Owner {
        info: TOKEN_USER::default(),
        _sid_bytes: [0; SECURITY_MAX_SID_SIZE as usize],
    };
    let mut length = 0;
    // SAFETY: the aligned buffer includes the token user and its variable SID.
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            (&raw mut data).cast(),
            std::mem::size_of::<Owner>() as u32,
            &mut length,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let mut text = std::ptr::null_mut();
    // SAFETY: data remains in scope and the SID is supplied by Windows.
    if unsafe { ConvertSidToStringSidW(data.info.User.Sid, &mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the returned string is NUL-terminated and allocated by LocalAlloc.
    let name = unsafe {
        let mut count = 0;
        while *text.add(count) != 0 {
            count += 1;
        }
        let value = String::from_utf16(std::slice::from_raw_parts(text, count));
        LocalFree(text.cast());
        value
    };
    name.map_err(|_| io::ErrorKind::InvalidData.into())
}

fn verified_process(pid: u32, expected: &Path, monitor: bool) -> io::Result<OwnedHandle> {
    let access = PROCESS_QUERY_LIMITED_INFORMATION | if monitor { PROCESS_SYNCHRONIZE } else { 0 };
    // SAFETY: no handle inheritance. OpenProcess returns null on failure.
    let raw = unsafe { OpenProcess(access, 0, pid) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: this is the only owner of the newly opened process handle.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut buffer = vec![0u16; 32768];
    let mut size = buffer.len() as u32;
    // SAFETY: the handle is live and size describes the writable UTF-16 buffer.
    if unsafe {
        QueryFullProcessImageNameW(handle.as_raw_handle(), 0, buffer.as_mut_ptr(), &mut size)
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let file = PathBuf::from(OsString::from_wide(&buffer[..size as usize]));
    if std::fs::canonicalize(&file)? != std::fs::canonicalize(expected)?
        && (!monitor || !super::image::accepts_admin_copy(expected, &file, &current_account()?)?)
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(handle)
}

fn create(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    make_pipe(name, first, false)
}

fn make_pipe(name: &str, first: bool, detail: bool) -> io::Result<NamedPipeServer> {
    // Only the owner may create instances. System and local administrators
    // can read. Detail requests add FILE_WRITE_DATA without FILE_APPEND_DATA.
    let rights = if detail {
        "D:P(A;;GA;;;OW)(A;;0x12008b;;;SY)(A;;0x12008b;;;BA)\0"
    } else {
        "D:P(A;;GA;;;OW)(A;;GR;;;SY)(A;;GR;;;BA)\0"
    };
    let sddl: Vec<u16> = rights.encode_utf16().collect();
    let mut sd = std::ptr::null_mut();
    // SAFETY: terminated UTF-16 input, valid output pointer, optional size omitted.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let mut attrs = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd,
        bInheritHandle: 0,
    };
    // SAFETY: the attributes and descriptor remain valid for CreateNamedPipe.
    // Windows copies the descriptor. Free the allocation on either result.
    unsafe {
        let pipe = ServerOptions::new()
            .access_inbound(detail)
            .access_outbound(true)
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .out_buffer_size(MAX_BYTES as u32 + 4)
            .create_with_security_attributes_raw(name, (&raw mut attrs).cast::<c_void>());
        LocalFree(sd);
        pipe
    }
}

async fn publish(
    mut pipe: NamedPipeServer,
    view: View,
    app: PathBuf,
    limit: Arc<Semaphore>,
) -> io::Result<()> {
    loop {
        match pipe.connect().await {
            Ok(()) => {}
            Err(e) if e.raw_os_error() == Some(232) => {
                pipe = create(endpoint(view), false)?;
                continue;
            }
            Err(e) => return Err(e),
        }
        // Keep the next listener open while writing the answer. Never leave
        // the name unclaimed between connections. Do not queue unbounded work.
        let next = create(endpoint(view), false)?;
        let result = match limit.try_acquire() {
            Ok(_permit) => bridge::query(&app, view).await,
            Err(_) => Err(ErrorCode::Busy),
        };
        let bytes = serde_json::to_vec(&report(view, result).reading)?;
        if bytes.len() <= MAX_BYTES {
            let _ = tokio::time::timeout(Duration::from_secs(1), async {
                pipe.write_u32_le(bytes.len() as u32).await?;
                pipe.write_all(&bytes).await
            })
            .await;
        }
        pipe = next;
    }
}

pub(super) async fn serve(pid: u32) -> io::Result<()> {
    let app = installed_app()?;
    let own = session(std::process::id())?;
    if own == 0 || own != session(pid)? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let process = verified_process(pid, &app, true)?;
    let limit = Arc::new(Semaphore::new(1));
    let mut work = JoinSet::new();
    for view in VIEWS {
        work.spawn(publish(
            create(endpoint(view), true)?,
            view,
            app.clone(),
            limit.clone(),
        ));
    }
    detail::start(&mut work, &app, limit)?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("argus-lifetime".into())
        .spawn(move || {
            // SAFETY: the owned process handle remains open for the entire wait.
            let result = unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) };
            let _ = tx.send(result == WAIT_OBJECT_0);
        })?;
    tokio::select! {
        res=rx=>if res==Ok(true){Ok(())}else{Err(io::Error::other("Argus wait failed"))},
        _=work.join_next()=>Err(io::Error::other("Argus session unavailable")),
    }
}

async fn receive(view: View) -> Result<Data, ErrorCode> {
    let mut pipe = ClientOptions::new()
        .read(true)
        .write(false)
        .security_qos_flags(SECURITY_ANONYMOUS)
        .open(endpoint(view))
        .map_err(|e| match e.raw_os_error() {
            Some(2) => ErrorCode::SessionRequired,
            Some(5) => ErrorCode::AccessDenied,
            Some(231) => ErrorCode::Busy,
            _ => ErrorCode::Unavailable,
        })?;
    let mut pid = 0;
    // SAFETY: this freshly opened pipe is still live and pid is writable.
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) } == 0 {
        return Err(ErrorCode::AccessDenied);
    }
    let path = std::env::current_exe()
        .map_err(|_| ErrorCode::Unavailable)?
        .with_file_name("joons-argus-session.exe");
    let _peer = verified_process(pid, &path, false).map_err(|_| ErrorCode::AccessDenied)?;
    let size = pipe
        .read_u32_le()
        .await
        .map_err(|_| ErrorCode::Unavailable)? as usize;
    if !(1..=MAX_BYTES).contains(&size) {
        return Err(ErrorCode::InvalidReply);
    }
    let mut bytes = vec![0; size];
    pipe.read_exact(&mut bytes)
        .await
        .map_err(|_| ErrorCode::InvalidReply)?;
    let reading: Reading = serde_json::from_slice(&bytes).map_err(|_| ErrorCode::InvalidReply)?;
    match reading {
        Reading::Ok { data } if matches!(data, Data::Overview(_)) == (view == View::Overview) => {
            Ok(data)
        }
        Reading::Ok { .. } => Err(ErrorCode::InvalidReply),
        Reading::Unavailable { error_code } => Err(error_code),
    }
}

pub(super) async fn read(view: View) -> Result<Data, ErrorCode> {
    let app = installed_app().map_err(|_| ErrorCode::NotInstalled)?;
    if session(std::process::id()).map_err(|_| ErrorCode::Unavailable)? != 0 {
        return bridge::query(&app, view).await;
    }
    tokio::time::timeout(Duration::from_secs(14), receive(view))
        .await
        .map_err(|_| ErrorCode::Timeout)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn local_aggregate_pipe_is_read_only_and_reusable() {
        let name = format!(r"\\.\pipe\JOONS.Check.Contract.{}", std::process::id());
        let mut listener = create(&name, true).unwrap();
        assert!(create(&name, true).is_err());
        for cycle in 0..2 {
            assert!(
                ClientOptions::new()
                    .read(false)
                    .write(true)
                    .open(&name)
                    .is_err()
            );
            let mut client = ClientOptions::new()
                .read(true)
                .write(false)
                .security_qos_flags(SECURITY_ANONYMOUS)
                .open(&name)
                .unwrap();
            listener.connect().await.unwrap();
            let next = create(&name, false).unwrap();
            listener.write_u32_le(cycle).await.unwrap();
            listener = next;
            assert_eq!(client.read_u32_le().await.unwrap(), cycle);
        }
    }
    #[test]
    fn own_account_is_a_single_sid_directory() {
        let account = current_account().unwrap();
        assert!(account.starts_with("S-1-"));
        assert!(
            account[4..]
                .split('-')
                .all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit()))
        );
    }
    #[test]
    fn image_verification_rejects_an_unrelated_program() {
        let exe = std::env::current_exe().unwrap();
        let pid = std::process::id();
        assert!(verified_process(pid, &exe, true).is_ok());
        assert!(verified_process(pid, &exe.with_file_name("missing-sibling.exe"), false).is_err());
    }
}
