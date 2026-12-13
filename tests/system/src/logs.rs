use std::borrow::Cow;

use futures::{FutureExt, future::BoxFuture};
use testcontainers::core::logs::{LogFrame, consumer::LogConsumer};

/// Prints every line a container logs with its name in front. The test runner shows the
/// output of a failed test, so the logs of the server and the bot come with it.
pub struct Prefixed(pub String);

impl LogConsumer for Prefixed {
    fn accept<'a>(&'a self, record: &'a LogFrame) -> BoxFuture<'a, ()> {
        async move {
            let bytes = match record {
                LogFrame::StdOut(bytes) | LogFrame::StdErr(bytes) => bytes,
            };
            for line in String::from_utf8_lossy(bytes).lines() {
                println!("[{}] {}", self.0, redacted(line));
            }
        }
        .boxed()
    }
}

/// A server prints its admin privilege key as `token=...` and TS6 its query key as
/// `apikey=...` on the first start. The test servers live for seconds, but test output
/// can end up in public CI logs.
fn redacted(line: &str) -> Cow<'_, str> {
    for key in ["token=", "apikey="] {
        if let Some(at) = line.find(key) {
            return format!("{}<redacted>", &line[..at + key.len()]).into();
        }
    }
    line.into()
}
