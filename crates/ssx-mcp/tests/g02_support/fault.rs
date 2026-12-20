//! Like W06's private RESP reply barrier, this relay only forwards requests
//! to disposable Valkey. It withholds one genuine, successful response and
//! closes that connection. It never fabricates a storage acknowledgement.
use crate::fixtures::CASE_DEADLINE;
use std::{
    io,
    path::Path,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UnixStream},
    sync::{Mutex, oneshot},
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use tokio_util::sync::CancellationToken;

const COMMIT: &[u8] =
    include_bytes!("../../../ssx-infra/src/valkey/saved_scripts/events/commit.lua");
const FRAME_LIMIT: usize = 1024 * 1024;
const MAX_NESTING: u8 = 16;
type Observation = Arc<Mutex<Option<oneshot::Sender<String>>>>;

pub struct CommitTarget {
    pub report_key: String,
    pub raw: Vec<u8>,
    pub lease: Vec<u8>,
}

pub struct CommitReplyLoss {
    pub url: String,
    target: Arc<OnceLock<CommitTarget>>,
    observed: Option<oneshot::Receiver<String>>,
    attempted_commits: Arc<AtomicUsize>,
    stop: CancellationToken,
    task: Option<JoinHandle<()>>,
}

impl CommitReplyLoss {
    pub async fn start(socket: &Path) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("redis://{}", listener.local_addr().unwrap());
        let (send, observed) = oneshot::channel();
        let signal = Arc::new(Mutex::new(Some(send)));
        let stop = CancellationToken::new();
        let cancel = stop.clone();
        let socket = Arc::new(socket.to_owned());
        let target = Arc::new(OnceLock::new());
        let target_for_task = target.clone();
        let attempted_commits = Arc::new(AtomicUsize::new(0));
        let commit_count = attempted_commits.clone();
        let task = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    () = cancel.cancelled() => break,
                    accepted = listener.accept() => {
                        let (client, _) = accepted.unwrap();
                        assert!(connections.len() < 32, "unexpected private Valkey connection fanout");
                        connections.spawn(forward(
                            client, socket.clone(), target_for_task.clone(), signal.clone(), commit_count.clone(),
                        ));
                    }
                    completed = connections.join_next(), if !connections.is_empty() => {
                        if let Err(error) = completed.unwrap().unwrap() {
                            assert!(matches!(error.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset), "{error}");
                        }
                    }
                }
            }
            connections.shutdown().await;
        });
        Self {
            url,
            target,
            observed: Some(observed),
            attempted_commits,
            stop,
            task: Some(task),
        }
    }

    pub fn arm(&self, target: CommitTarget) {
        assert!(
            self.target.set(target).is_ok(),
            "saved commit barrier already armed"
        );
    }

    pub async fn lost_acknowledgement(&mut self) -> String {
        timeout(CASE_DEADLINE, self.observed.take().unwrap())
            .await
            .expect("saved commit reply loss barrier deadline")
            .expect("relay closed without evidence of a lost committed reply")
    }

    pub async fn finish(mut self) {
        self.stop.cancel();
        timeout(Duration::from_secs(4), self.task.take().unwrap())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            self.attempted_commits.load(Ordering::SeqCst),
            1,
            "unexpected retry of uncertain commit"
        );
    }
}

impl Drop for CommitReplyLoss {
    fn drop(&mut self) {
        self.stop.cancel();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn forward(
    mut client: TcpStream,
    socket: Arc<std::path::PathBuf>,
    selected: Arc<OnceLock<CommitTarget>>,
    signal: Observation,
    commit_count: Arc<AtomicUsize>,
) -> io::Result<()> {
    let mut upstream = UnixStream::connect(socket.as_path()).await?;
    let mut commands = Vec::new();
    let mut replies = Vec::new();
    while let Some(request) = frame(&mut client, &mut commands).await? {
        let target = is_commit(&request, &selected);
        if target {
            commit_count.fetch_add(1, Ordering::SeqCst);
        }
        upstream.write_all(&request).await?;
        let reply = frame(&mut upstream, &mut replies)
            .await?
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        if target {
            let Some((1, cursor)) = redis::parse_redis_value(&reply)
                .ok()
                .and_then(|reply| redis::from_redis_value::<(i64, String)>(reply).ok())
            else {
                client.write_all(&reply).await?;
                return Err(io::Error::other("held saved publication did not commit"));
            };
            let observer = signal
                .lock()
                .await
                .take()
                .expect("duplicate committed response for the one selected publication");
            assert!(
                !cursor.is_empty(),
                "Valkey success omitted its durable event cursor"
            );
            client.shutdown().await?;
            observer
                .send(cursor)
                .expect("commit reply observer dropped");
            return Ok(());
        }
        client.write_all(&reply).await?;
    }
    Ok(())
}

fn is_commit(request: &[u8], selected: &OnceLock<CommitTarget>) -> bool {
    let Ok(redis::Value::Array(args)) = redis::parse_redis_value(request) else {
        return false;
    };
    let arg = |index: usize| match args.get(index) {
        Some(redis::Value::BulkString(value)) => value.as_slice(),
        _ => &[],
    };
    if arg(0) != b"EVAL" || arg(1) != COMMIT {
        return false;
    }
    let target = selected
        .get()
        .expect("saved publication arrived before the held claim was verified");
    // EVAL, script and key count are followed by seven keys, then the CAS
    // bytes and the lease token as the first two script arguments.
    assert!(
        arg(2) == b"7"
            && arg(5) == target.report_key.as_bytes()
            && arg(10) == target.raw.as_slice()
            && arg(11) == target.lease.as_slice(),
        "saved publication did not use the verified held claim"
    );
    true
}

fn invalid_frame() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid or oversized private RESP frame",
    )
}

// W06's RESP fixture computes the first complete frame while leaving any
// pipelined bytes buffered. This version also bounds recursion and bytes.
fn frame_length(bytes: &[u8], depth: u8) -> io::Result<Option<usize>> {
    if bytes.len() > FRAME_LIMIT || depth > MAX_NESTING {
        return Err(invalid_frame());
    }
    let Some(line_end) = bytes.windows(2).position(|window| window == b"\r\n") else {
        return Ok(None);
    };
    if line_end == 0 {
        return Err(invalid_frame());
    }
    let body = line_end + 2;
    let number = || {
        std::str::from_utf8(&bytes[1..line_end])
            .ok()
            .and_then(|digits| digits.parse::<i64>().ok())
            .ok_or_else(invalid_frame)
    };
    match bytes[0] {
        b'$' | b'!' | b'=' => {
            let count = number()?;
            if count == -1 {
                return Ok(Some(body));
            }
            let count = usize::try_from(count).map_err(|_| invalid_frame())?;
            let end = body
                .checked_add(count)
                .and_then(|end| end.checked_add(2))
                .filter(|end| *end <= FRAME_LIMIT)
                .ok_or_else(invalid_frame)?;
            if bytes.len() < end {
                return Ok(None);
            }
            if bytes[end - 2..end] != *b"\r\n" {
                return Err(invalid_frame());
            }
            Ok(Some(end))
        }
        b'*' | b'%' | b'~' | b'>' | b'|' => {
            let count = number()?;
            if count == -1 {
                return Ok(Some(body));
            }
            let count = usize::try_from(count).map_err(|_| invalid_frame())?;
            let count = count
                .checked_mul(if matches!(bytes[0], b'%' | b'|') {
                    2
                } else {
                    1
                })
                .filter(|count| *count <= FRAME_LIMIT / 3)
                .ok_or_else(invalid_frame)?;
            let mut end = body;
            for _ in 0..count {
                let Some(nested) = frame_length(&bytes[end..], depth + 1)? else {
                    return Ok(None);
                };
                end += nested;
            }
            Ok(Some(end))
        }
        b'+' | b'-' | b':' | b'_' | b'#' | b',' | b'(' => Ok(Some(body)),
        _ => Err(invalid_frame()),
    }
}

async fn frame<R: AsyncRead + Unpin>(
    reader: &mut R,
    buffer: &mut Vec<u8>,
) -> io::Result<Option<Vec<u8>>> {
    loop {
        if let Some(length) = frame_length(buffer, 0)? {
            return Ok(Some(buffer.drain(..length).collect()));
        }
        let mut chunk = [0; 4096];
        let read = reader.read(&mut chunk).await?;
        if read == 0 {
            return if buffer.is_empty() {
                Ok(None)
            } else {
                Err(io::ErrorKind::UnexpectedEof.into())
            };
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
}
