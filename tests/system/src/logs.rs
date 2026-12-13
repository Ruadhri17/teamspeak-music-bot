use std::borrow::Cow;

use futures::{FutureExt, future::BoxFuture};
use testcontainers::core::logs::{LogFrame, consumer::LogConsumer};

/// Prints every line a container logs with its name in front. The test runner shows the
/// output of a failed test, so the logs of the server and the bot come with it.
pub(crate) struct Prefixed(pub(crate) String);

impl LogConsumer for Prefixed {
    fn accept<'a>(&'a self, record: &'a LogFrame) -> BoxFuture<'a, ()> {
        for line in String::from_utf8_lossy(record.bytes()).lines() {
            println!("[{}] {}", self.0, redacted(line));
        }
        futures::future::ready(()).boxed()
    }
}

/// A server prints its admin privilege key as `token=...`, its query key as `apikey=...`
/// and TS3 the query password as `password= "..."` on the first start. The test servers
/// live for seconds, but test output can end up in public CI logs. The line is cut at the
/// first key in it.
fn redacted(line: &str) -> Cow<'_, str> {
    let first = ["token=", "apikey=", "password="]
        .into_iter()
        .filter_map(|key| line.find(key).map(|at| at + key.len()))
        .min();
    match first {
        Some(end) => format!("{}<redacted>", &line[..end]).into(),
        None => line.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::redacted;

    #[test]
    fn redacted_cuts_at_the_first_key_of_the_line() {
        assert_eq!(redacted("plain line"), "plain line");
        assert_eq!(redacted("  token=abc"), "  token=<redacted>");
        assert_eq!(
            redacted("password= \"x\", token=abc"),
            "password=<redacted>"
        );
        assert_eq!(redacted("apikey=k password=p"), "apikey=<redacted>");
    }
}
