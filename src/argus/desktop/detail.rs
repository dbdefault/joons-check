//! Local, typed requests from the packaged Check client. Both ends verify the
//! peer image before sending any payload. The companion never executes input.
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
    System::Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId},
};

const ENDPOINT: &str = r"\\.\pipe\JOONS.Check.Argus.v1.Query";
const MAX_REQUEST: usize = 2048;
const MAX_ANSWER: usize = 192 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(2);

fn make(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    make_pipe(name, first, true)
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

fn client_guard(pipe: &NamedPipeServer) -> io::Result<OwnedHandle> {
    let mut pid = 0;
    // SAFETY: the connected server remains alive and pid points to a u32.
    if unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut pid) } == 0
        || session(pid)? != 0
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    verified_process(
        pid,
        &std::env::current_exe()?.with_file_name("joons-check.exe"),
        false,
    )
}

async fn read_query(pipe: &mut NamedPipeServer) -> io::Result<Query> {
    let n = pipe.read_u32_le().await? as usize;
    if !(2..=MAX_REQUEST).contains(&n) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; n];
    pipe.read_exact(&mut bytes).await?;
    let value = serde_json::from_slice(&bytes).map_err(|_| io::ErrorKind::InvalidData)?;
    Query::parse(value).ok_or_else(|| io::ErrorKind::InvalidData.into())
}

async fn answer(pipe: &mut NamedPipeServer, app: &Path, limit: &Semaphore) -> io::Result<()> {
    let _client = client_guard(pipe)?;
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

async fn publish(mut pipe: NamedPipeServer, app: PathBuf, limit: Arc<Semaphore>) -> io::Result<()> {
    loop {
        match pipe.connect().await {
            Ok(()) => {}
            Err(e) if e.raw_os_error() == Some(232) => {
                pipe = make(ENDPOINT, false)?;
                continue;
            }
            Err(e) => return Err(e),
        }
        let next = make(ENDPOINT, false)?;
        // A disconnect, invalid request or untrusted client ends only this exchange.
        let _ = answer(&mut pipe, &app, &limit).await;
        pipe = next;
    }
}

pub(super) fn start(
    work: &mut tokio::task::JoinSet<io::Result<()>>,
    app: &Path,
    limit: Arc<Semaphore>,
) -> io::Result<()> {
    work.spawn(publish(make(ENDPOINT, true)?, app.to_owned(), limit));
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
    // SAFETY: the open pipe stays in scope and pid points to a u32.
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) } == 0
        || session(pid).map_err(|_| AccessDenied)? == 0
    {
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
        let mut listener = make(&name, true).unwrap();
        assert!(make(&name, true).is_err());
        for _ in 0..2 {
            let mut client = connect(&name).unwrap();
            listener.connect().await.unwrap();
            let next = make(&name, false).unwrap();
            // A unit-test executable is not the packaged Check sibling.
            assert!(client_guard(&listener).is_err());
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
            let mut server = make(&name, true).unwrap();
            let mut client = connect(&name).unwrap();
            server.connect().await.unwrap();
            client.write_u32_le(b.1).await.unwrap();
            client.write_all(b.0).await.unwrap();
            assert!(read_query(&mut server).await.is_err());
        }
    }
}
