//! Local, typed requests from session zero. The desktop can pin the service
//! account when Windows denies access to the caller's process object. The
//! companion never executes input and cannot access the client's token.
use super::super::account::{self, Account};
use super::super::query::{self, Query, Report};
use super::{ErrorCode, NamedPipeServer, installed_app, make_pipe, session, verified_process};
use std::{
    io,
    os::windows::io::{AsRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::windows::named_pipe::NamedPipeClient,
    sync::Semaphore,
};
use windows_sys::Win32::{
    Foundation::{GENERIC_READ, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{
        CreateFileW, FILE_FLAG_OVERLAPPED, FILE_WRITE_DATA, OPEN_EXISTING, SECURITY_ANONYMOUS,
        SECURITY_SQOS_PRESENT,
    },
    System::Pipes::{
        GetNamedPipeClientProcessId, GetNamedPipeClientSessionId, GetNamedPipeServerProcessId,
        GetNamedPipeServerSessionId,
    },
};

const ENDPOINT: &str = r"\\.\pipe\JOONS.Check.Argus.v1.Query";
const MAX_REQUEST: usize = 2048;
const MAX_ANSWER: usize = 192 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(2);

fn make(name: &str, first: bool, binding: Option<&Account>) -> io::Result<NamedPipeServer> {
    let rights = binding.map(Account::rights);
    let acl = rights
        .as_deref()
        .unwrap_or("D:P(A;;GA;;;OW)(A;;0x12008b;;;SY)(A;;0x12008b;;;BA)\0");
    make_pipe(name, first, Some(acl))
}

fn connect(name: &str) -> io::Result<NamedPipeClient> {
    let addr: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: a terminated constant or test name, non-inheritable handle and
    // anonymous security level. FILE_WRITE_DATA excludes create-instance rights.
    let h = unsafe {
        CreateFileW(
            addr.as_ptr(),
            GENERIC_READ | FILE_WRITE_DATA,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: this transfers ownership of the open overlapped handle to Tokio.
    unsafe { NamedPipeClient::from_raw_handle(h) }
}

fn client_guard(
    pipe: &NamedPipeServer,
    binding: Option<&Account>,
) -> io::Result<Option<OwnedHandle>> {
    let mut pid = 0;
    let mut id = u32::MAX;
    // SAFETY: both output variables live across their synchronous calls.
    // Use the connected pipe, not a second, more privileged process query.
    let ok = unsafe {
        GetNamedPipeClientSessionId(pipe.as_raw_handle(), &mut id) != 0
            && GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut pid) != 0
    };
    if !ok || id != 0 || pid == 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let handle = match super::open_process(pid, false) {
        Ok(handle) => handle,
        // The OS already authenticated the caller against this instance's
        // pinned account ACL. Only this specific OpenProcess denial can use
        // account authentication. Never accept an image mismatch.
        Err(e) if binding.is_some() && e.raw_os_error() == Some(5) => return Ok(None),
        Err(e) => return Err(e),
    };
    let expected = std::env::current_exe()?.with_file_name("joons-check.exe");
    super::verify_image(handle, &expected, false).map(Some)
}

async fn read_query(pipe: &mut NamedPipeServer) -> io::Result<Query> {
    let n = pipe.read_u32_le().await? as usize;
    if !(2..=MAX_REQUEST).contains(&n) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; n];
    pipe.read_exact(&mut bytes).await?;
    let value = serde_json::from_slice(&bytes).map_err(|_| io::ErrorKind::InvalidData)?;
    Query::parse(value).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))
}

async fn answer(
    pipe: &mut NamedPipeServer,
    app: &Path,
    limit: &Semaphore,
    binding: Option<&Account>,
) -> io::Result<()> {
    let _client = client_guard(pipe, binding)?;
    let q = tokio::time::timeout(IO_TIMEOUT, read_query(pipe)).await??;
    let response = match limit.try_acquire() {
        Ok(_permit) => query::direct(app, &q).await,
        Err(_) => Report::unavailable(q.operation, ErrorCode::Busy),
    };
    let mut bytes = serde_json::to_vec(&response)?;
    if bytes.len() > MAX_ANSWER {
        bytes = serde_json::to_vec(&Report::unavailable(q.operation, ErrorCode::InvalidReply))?;
    }
    tokio::time::timeout(IO_TIMEOUT, async {
        pipe.write_u32_le(bytes.len() as u32).await?;
        pipe.write_all(&bytes).await
    })
    .await?
}

async fn publish(
    mut pipe: NamedPipeServer,
    app: PathBuf,
    limit: Arc<Semaphore>,
    binding: Option<Account>,
) -> io::Result<()> {
    loop {
        match pipe.connect().await {
            Ok(()) => {}
            Err(e) if e.raw_os_error() == Some(232) => {
                pipe = make(ENDPOINT, false, binding.as_ref())?;
                continue;
            }
            Err(e) => return Err(e),
        }
        let next = make(ENDPOINT, false, binding.as_ref())?;
        // A disconnect, invalid request or untrusted client ends only this exchange.
        let _ = answer(&mut pipe, &app, &limit, binding.as_ref()).await;
        pipe = next;
    }
}

pub(super) fn start(
    work: &mut tokio::task::JoinSet<io::Result<()>>,
    app: &Path,
    limit: Arc<Semaphore>,
) -> io::Result<()> {
    let binding = account::load(&std::env::current_exe()?.with_file_name("argus-client.sid"))?;
    let pipe = make(ENDPOINT, true, binding.as_ref())?;
    work.spawn(publish(pipe, app.to_owned(), limit, binding));
    Ok(())
}

async fn fetch(q: &Query) -> Result<Report, ErrorCode> {
    use ErrorCode::*;
    let mut pipe = connect(ENDPOINT).map_err(|e| match e.raw_os_error() {
        Some(2) => SessionRequired,
        Some(5) => AccessDenied,
        Some(231) => Busy,
        _ => Unavailable,
    })?;
    let mut pid = 0;
    let mut id = 0;
    // SAFETY: the pipe is live and both outputs are writable.
    let ok = unsafe {
        GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) != 0
            && GetNamedPipeServerSessionId(pipe.as_raw_handle(), &mut id) != 0
    };
    if !ok || id == 0 || pid == 0 {
        return Err(AccessDenied);
    }
    let helper = std::env::current_exe()
        .map_err(|_| Unavailable)?
        .with_file_name("joons-argus-session.exe");
    let _server = verified_process(pid, &helper, false).map_err(|_| AccessDenied)?;
    let data = serde_json::to_vec(q).map_err(|_| InvalidReply)?;
    if data.len() > MAX_REQUEST {
        return Err(InvalidReply);
    }
    pipe.write_u32_le(data.len() as u32)
        .await
        .map_err(|_| Unavailable)?;
    pipe.write_all(&data).await.map_err(|_| Unavailable)?;
    let n = pipe.read_u32_le().await.map_err(|_| Unavailable)? as usize;
    if !(1..=MAX_ANSWER).contains(&n) {
        return Err(InvalidReply);
    }
    let mut response = vec![0; n];
    pipe.read_exact(&mut response)
        .await
        .map_err(|_| InvalidReply)?;
    let report: Report = serde_json::from_slice(&response).map_err(|_| InvalidReply)?;
    report
        .matches_request(q)
        .then_some(report)
        .ok_or(InvalidReply)
}

pub(in crate::argus) async fn read(q: Query) -> Report {
    let fail = |e| Report::unavailable(q.operation, e);
    let app = match installed_app() {
        Ok(app) => app,
        Err(err) => return fail(super::bridge::program_error(err)),
    };
    let Ok(id) = session(std::process::id()) else {
        return fail(ErrorCode::Unavailable);
    };
    if id != 0 {
        return query::direct(&app, &q).await;
    }
    match tokio::time::timeout(Duration::from_secs(16), fetch(&q)).await {
        Ok(Ok(report)) => report,
        Ok(Err(e)) => fail(e),
        Err(_) => fail(ErrorCode::Timeout),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn detail_channel_rejects_a_non_check_client_and_is_reusable() {
        let name = format!(r"\\.\pipe\JOONS.Check.QueryTest.{}", std::process::id());
        let mut listener = make(&name, true, None).unwrap();
        assert!(make(&name, true, None).is_err());
        for _ in 0..2 {
            let mut client = connect(&name).unwrap();
            listener.connect().await.unwrap();
            let next = make(&name, false, None).unwrap();
            // A unit-test executable is not the packaged Check sibling.
            assert!(client_guard(&listener, None).is_err());
            client.write_u32_le(2).await.unwrap();
            client.write_all(b"{}").await.unwrap();
            let q = read_query(&mut listener).await.unwrap();
            assert_eq!(
                serde_json::to_value(q).unwrap(),
                serde_json::json!({"operation":"get_overview"})
            );
            listener.write_u32_le(3).await.unwrap();
            assert_eq!(client.read_u32_le().await.unwrap(), 3);
            listener = next;
        }
    }
    #[tokio::test]
    async fn a_pinned_acl_does_not_accept_the_wrong_readable_image() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("argus-client.sid");
        std::fs::write(&path, "S-1-5-21-123-456-789-1001").unwrap();
        let binding = account::load(&path).unwrap().unwrap();
        let name = format!(r"\\.\pipe\JOONS.Check.BoundTest.{}", std::process::id());
        let server = make(&name, true, Some(&binding)).unwrap();
        let _client = connect(&name).unwrap();
        server.connect().await.unwrap();
        assert!(client_guard(&server, Some(&binding)).is_err());
        // Ensure the owner can keep a listener open on the same restricted pipe.
        make(&name, false, Some(&binding)).unwrap();
    }
    #[tokio::test]
    async fn oversized_and_non_query_frames_fail_before_launch() {
        for (i, b) in [
            (&b""[..], 8193u32),
            (&b"{}"[..], 0),
            (&b"null"[..], 4),
            (&b"{\"command\":1}"[..], 13),
        ]
        .iter()
        .enumerate()
        {
            let name = format!(r"\\.\pipe\JOONS.Check.BadQuery.{}.{i}", std::process::id());
            let mut server = make(&name, true, None).unwrap();
            let mut client = connect(&name).unwrap();
            server.connect().await.unwrap();
            client.write_u32_le(b.1).await.unwrap();
            client.write_all(b.0).await.unwrap();
            assert!(read_query(&mut server).await.is_err());
        }
    }
}
