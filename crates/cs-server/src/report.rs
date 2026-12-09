//! How an error reaches the operator: the whole cause chain on one line.

use std::error::Error;

/// `error` followed by each of its causes, joined by `": "`, so a nested OS error (the reason a
/// port could not be bound, a file could not be opened) reaches the operator. A cause whose text
/// the message already shows (an error that formats its source into its own message) is not
/// repeated.
#[must_use]
pub fn chain(error: &(dyn Error + 'static)) -> String {
    let mut message = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        let text = error.to_string();
        if !text.is_empty() && !message.contains(&text) {
            message.push_str(": ");
            message.push_str(&text);
        }
        cause = error.source();
    }
    message
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::io;

    use super::*;
    use crate::net::NetworkError;
    use crate::server::ServerError;

    /// SRV-001: a server that cannot open a listener says which one, at which address, and why,
    /// in the OS's words; a cause already in a message is not printed twice.
    #[test]
    fn srv_001_the_printed_error_carries_every_cause_once() {
        let os = io::Error::new(
            io::ErrorKind::AddrInUse,
            "Only one usage of each socket address is normally permitted. (os error 10048)",
        );
        let error = ServerError::from(NetworkError::Listen {
            listener: "login".to_owned(),
            source: cs_net::ConnectError::Bind {
                addr: "0.0.0.0:15100".parse().unwrap(),
                source: os,
            },
        });
        assert_eq!(
            chain(&error),
            "could not open the login listener: could not listen on 0.0.0.0:15100: \
             Only one usage of each socket address is normally permitted. (os error 10048)"
        );

        // A transport I/O failure no longer hides its cause.
        let error = ServerError::from(NetworkError::Transport(cs_net::ConnectError::Io(
            io::Error::other("provider failed"),
        )));
        assert_eq!(chain(&error), "TCP I/O failed: provider failed");

        // An error that formats its source into its message prints it once.
        let error = NetworkError::TlsKey(io::Error::from(io::ErrorKind::NotFound));
        assert_eq!(chain(&error), error.to_string());
        assert_eq!(chain(&error).matches("not found").count(), 1, "{}", chain(&error));
    }
}
