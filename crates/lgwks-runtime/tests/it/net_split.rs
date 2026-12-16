//! The split halves of a stream are reachable through `rt::net` alone (#366).
//!
//! moo's MCP proxy writes a request line in one function and reads the reply
//! in another, so it has to *name* the halves `into_split` hands back. These
//! tests are that consumer: every signature below names its types through
//! `lgwks_runtime::rt`, never `tokio`, and a real loopback socket carries a line
//! each way, so the names are proven to be the types the stream really splits
//! into rather than ones that merely compile.

#![cfg(all(feature = "net", feature = "io", feature = "time"))]

use std::error::Error;
use std::time::Duration;

use lgwks_runtime::rt::io::{AsyncBufReadExt as _, AsyncRead, AsyncWriteExt as _, BufReader};
use lgwks_runtime::rt::net::{TcpListener, TcpStream, tcp};
use lgwks_runtime::rt::runtime::Runtime;
use lgwks_runtime::rt::time::timeout;

/// A test's result: an error fails it with the error's text.
type TestResult = Result<(), Box<dyn Error>>;

/// How long one loopback step may take before the test calls it wedged.
const STEP: Duration = Duration::from_secs(10);

/// Read one line from any read half, handing the half back for a reunite.
async fn receive_line<R: AsyncRead + Unpin>(read: R) -> std::io::Result<(String, R)> {
    let mut reader = BufReader::new(read);
    let mut line = String::new();
    reader.read_line(&mut line).await?;
    Ok((line, reader.into_inner()))
}

/// Write one line through an owned TCP write half: the proxy's request side.
async fn send_tcp_line(write: &mut tcp::OwnedWriteHalf, line: &str) -> std::io::Result<()> {
    write.write_all(line.as_bytes()).await?;
    write.write_all(b"\n").await
}

/// Both ends of one loopback TCP stream: the client and the accepted socket.
async fn tcp_pair() -> Result<(TcpStream, TcpStream), Box<dyn Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let (client, accepted) = timeout(STEP, async {
        lgwks_runtime::rt::join!(TcpStream::connect(address), listener.accept())
    })
    .await?;
    Ok((client?, accepted?.0))
}

#[test]
fn owned_tcp_halves_carry_a_line_each_way_and_reunite() -> TestResult {
    Runtime::new()?.block_on(async {
        let (client, accepted) = tcp_pair().await?;
        let (client_read, mut client_write): (tcp::OwnedReadHalf, tcp::OwnedWriteHalf) =
            client.into_split();
        let (server_read, mut server_write) = accepted.into_split();

        send_tcp_line(&mut client_write, "request").await?;
        let (request, server_read) = timeout(STEP, receive_line(server_read)).await??;
        assert_eq!(request, "request\n");
        send_tcp_line(&mut server_write, "reply").await?;
        let (reply, client_read) = timeout(STEP, receive_line(client_read)).await??;
        assert_eq!(reply, "reply\n");

        // Halves of two streams are refused with the error the facade names,
        // and each half goes back to the stream it came from.
        let refused: Result<TcpStream, tcp::ReuniteError> = client_read.reunite(server_write);
        let Err(tcp::ReuniteError(client_read, server_write)) = refused else {
            return Err("halves of two streams reunited".into());
        };
        client_read.reunite(client_write)?;
        server_read.reunite(server_write)?;
        Ok(())
    })
}

#[test]
fn borrowed_tcp_halves_are_named_through_the_facade() -> TestResult {
    /// Borrowed halves typed in a signature, as a caller splitting in place
    /// writes it.
    async fn echo_once(
        read: tcp::ReadHalf<'_>,
        mut write: tcp::WriteHalf<'_>,
    ) -> std::io::Result<String> {
        let (line, _) = receive_line(read).await?;
        write.write_all(line.as_bytes()).await?;
        Ok(line)
    }
    Runtime::new()?.block_on(async {
        let (mut client, mut accepted) = tcp_pair().await?;
        client.write_all(b"ping\n").await?;
        let (read, write) = accepted.split();
        assert_eq!(timeout(STEP, echo_once(read, write)).await??, "ping\n");
        let (back, _) = timeout(STEP, receive_line(&mut client)).await??;
        assert_eq!(back, "ping\n");
        Ok(())
    })
}

#[cfg(unix)]
mod unix_socket {
    use std::error::Error;

    use lgwks_runtime::rt::io::AsyncWriteExt as _;
    use lgwks_runtime::rt::net::{UnixListener, UnixStream, unix};
    use lgwks_runtime::rt::runtime::Runtime;
    use lgwks_runtime::rt::time::timeout;

    use super::{STEP, TestResult, receive_line};
    use crate::scratch::Scratch;

    /// Write one line through an owned Unix write half: moo's request side.
    async fn send_unix_line(write: &mut unix::OwnedWriteHalf, line: &str) -> std::io::Result<()> {
        write.write_all(line.as_bytes()).await?;
        write.write_all(b"\n").await
    }

    /// Both ends of one Unix stream over a socket in `scratch`. The tag and the
    /// socket name are short because a socket path is capped near 104 bytes.
    async fn unix_pair(scratch: &Scratch) -> Result<(UnixStream, UnixStream), Box<dyn Error>> {
        let socket = scratch.path().join("s");
        let listener = UnixListener::bind(&socket)?;
        let (client, accepted) = timeout(STEP, async {
            lgwks_runtime::rt::join!(UnixStream::connect(&socket), listener.accept())
        })
        .await?;
        Ok((client?, accepted?.0))
    }

    #[test]
    fn owned_unix_halves_carry_a_line_each_way_and_reunite() -> TestResult {
        let scratch = Scratch::new("ns")?;
        Runtime::new()?.block_on(async {
            let (client, accepted) = unix_pair(&scratch).await?;
            let (client_read, mut client_write) = client.into_split();
            let (server_read, mut server_write): (unix::OwnedReadHalf, unix::OwnedWriteHalf) =
                accepted.into_split();

            send_unix_line(&mut client_write, "request").await?;
            let (request, server_read) = timeout(STEP, receive_line(server_read)).await??;
            assert_eq!(request, "request\n");
            send_unix_line(&mut server_write, "reply").await?;
            let (reply, client_read) = timeout(STEP, receive_line(client_read)).await??;
            assert_eq!(reply, "reply\n");

            let refused: Result<UnixStream, unix::ReuniteError> = client_read.reunite(server_write);
            let Err(unix::ReuniteError(client_read, server_write)) = refused else {
                return Err("halves of two streams reunited".into());
            };
            client_read.reunite(client_write)?;
            server_read.reunite(server_write)?;
            Ok(())
        })
    }

    /// A pipe read through the facade waits on readiness, so a silent pipe
    /// holds no thread and a cancel reaches its read (#1251). One worker and
    /// one blocking thread make it exact: a reader parked on the blocking pool
    /// would hold the only thread, and the second pipe's read could never run.
    /// Source: logical_ci's 10,000-lane profile of 2026-12-10, where each live
    /// lane parked two blocking threads in FIFO reads that no cancel reached.
    #[cfg(feature = "sync")]
    #[test]
    fn a_fifo_read_through_the_facade_waits_on_readiness_and_hears_a_cancel() -> TestResult {
        use std::io::Write as _;

        use lgwks_runtime::rt::io::AsyncReadExt as _;
        use lgwks_runtime::rt::net::unix::pipe;
        use lgwks_runtime::rt::sync::CancellationToken;

        /// One end of an OS pipe, read on readiness through the facade.
        fn reader(end: std::io::PipeReader) -> std::io::Result<pipe::Receiver> {
            pipe::Receiver::from_owned_fd(std::os::fd::OwnedFd::from(end))
        }

        let one = std::num::NonZeroUsize::new(1);
        let runtime = lgwks_runtime::rt::runtime::Builder::new()
            .worker_threads(one)
            .max_blocking_threads(one)
            .build()?;
        let (silent_rx, silent_tx) = std::io::pipe()?;
        let (ready_rx, mut ready_tx) = std::io::pipe()?;
        ready_tx.write_all(b"ready")?;
        let ended = runtime.block_on(async {
            // An end registers with the runtime it is opened on.
            let (mut silent_rx, mut ready_rx) = (reader(silent_rx)?, reader(ready_rx)?);
            let token = CancellationToken::new();
            let mut silent = [0u8; 8];
            let mut ready = [0u8; 8];
            let (cancelled, read) = timeout(STEP, async {
                lgwks_runtime::rt::join!(
                    token.run_until_cancelled(silent_rx.read(&mut silent)),
                    async {
                        let read = ready_rx.read(&mut ready).await;
                        token.cancel();
                        read
                    }
                )
            })
            .await?;
            assert!(
                cancelled.is_none(),
                "a silent pipe's read did not hear its cancel"
            );
            let read = read?;
            assert_eq!(ready.get(..read), Some(&b"ready"[..]));
            Ok::<(), Box<dyn Error>>(())
        });
        // A reader still parked in the silent pipe ends here, so the runtime's
        // drop never waits on it, whichever way the test went.
        drop(silent_tx);
        ended
    }

    #[test]
    fn borrowed_unix_halves_are_named_through_the_facade() -> TestResult {
        async fn echo_once(
            read: unix::ReadHalf<'_>,
            mut write: unix::WriteHalf<'_>,
        ) -> std::io::Result<String> {
            let (line, _) = receive_line(read).await?;
            write.write_all(line.as_bytes()).await?;
            Ok(line)
        }
        let scratch = Scratch::new("nb")?;
        Runtime::new()?.block_on(async {
            let (mut client, mut accepted) = unix_pair(&scratch).await?;
            client.write_all(b"ping\n").await?;
            let (read, write) = accepted.split();
            assert_eq!(timeout(STEP, echo_once(read, write)).await??, "ping\n");
            let (back, _) = timeout(STEP, receive_line(&mut client)).await??;
            assert_eq!(back, "ping\n");
            Ok(())
        })
    }
}
