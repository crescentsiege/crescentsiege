# cs-net

`cs-net` transports typed `cs-proto` messages over TCP. The server calls
`Listener::bind(ListenerConfig::new(addr, tls))`, then `listener.accept().await`.
The listener hands back the verified transport and the immediate and effective
peer addresses. A single port can serve several roles. The caller chooses a role
from the inbound protocol messages. Call `accept` again after a rejected peer.
An internal accept loop runs independently of callers and of individual peers'
handshakes. Its semaphore bounds PROXY prefaces and TLS handshakes together.
Finished connections go through a bounded queue. If that queue fills, excess
completed connections receive a best-effort `Disconnect { other }` and the
listener logs at most one warning per minute. Callers get completed connections
ahead of the bounded stream of establishment errors. TCP resource errors
back off for 100 ms before retrying.

The client calls `connect(addr, host, tls).await` or `connect_with_config`.
`ServerTls::from_der` configures the server's certificate chain and private key.
`ClientTls::trusted_roots()` loads the operating system's trust roots with
`rustls-native-certs`. Each policy and its clones share a successful root
load. Root-loading errors are logged even if some roots load successfully.
Rustls verifies the host name and certificate chain.
The platform verifier's dependency graph includes a disallowed license, and
the license-compatible bundled roots are affected by RUSTSEC-2026-0381.
`ClientTls::from_pins` accepts standard padded base64 SHA-256 hashes of the full
DER SubjectPublicKeyInfo in the leaf certificate. A nonempty pin list replaces
chain and host validation. TLS still verifies possession of the pinned private
key. An empty list selects platform root verification. The optional `dev-plaintext`
feature requires explicit configuration and loopback addresses at both ends.

Split either connection into a `ConnectionHandle` and `Inbound`. Use `try_send`
to queue an outbound message. Full and closed errors return the original
message in a box. The transport counts unreliable messages it sheds above
half capacity. Once the outbound queue fills, the saturation deadline remains
active until occupancy drains to half capacity or below. Use `close(reason)`
to send Disconnect promptly, or `close_after_flush(reason)` to finish queued
messages first. The configured close timeout covers all close writes and shutdown. The receiver yields decoded application
messages and then one `Event::Closed`. A TCP loss with no wire reason reports
`Other`. Dropping the inbound receiver ends the connection.

The transport answers Ping and consumes Pong internally. The idle timeout
measures time since the last accepted complete inbound frame. The clock pauses while
the application cannot receive a decoded message. The separate
`application_stall_timeout` defaults to 30 seconds and closes with `Other`
if the application stalls. The first-message deadline requires a valid
accepted message, including a transport control message. The session
layer selects a negotiated version with `set_protocol_version`. The codec uses
minor zero until then. Call `set_limits_phase` before permitting the peer to send
frames under the new ceiling and `clear_login_deadline` after authentication.
These methods are independent. The client has no local authentication deadline.

On either endpoint, `split_with(hook)` installs a connection-owned mutable
hook before the reader consumes its first frame. Use `split()` for the default
policy. The hook receives the message ID and schema metadata before body
decoding. Dropped frames are drained without body allocation or decompression
and do not refresh the idle deadline. Unknown IDs cause a protocol error.

Set `ListenerConfig::admission` to check the immediate TCP peer before any reads
and to check the forwarded client after a valid PROXY preface and before TLS.
`AdmissionStage::TcpPeer` identifies the first check and carries the trusted
proxy flag. `AdmissionStage::ForwardedClient` identifies the second check.
Each check can return an owned permit for the connection lifetime. IPv4-mapped
IPv6 addresses are canonicalized to IPv4. Keep callbacks short and nonblocking.

For a trusted proxy IP, the listener expects a PROXY v2 TCP/IPv4 or TCP/IPv6
preface with a forwarded source address. The 528-byte ceiling includes the
fixed prefix, addresses, and any TLVs. The parser checks TLV framing and ignores
their contents. A listed proxy can send a PROXY v2 LOCAL health check.
The listener consumes its bounded payload and closes it quietly.
A PROXY command whose source is the proxy's own address (a health check that
carries the check connection's addresses) is the proxy's own connection:
`Limits` admits it with no per-address slot, as it admits the proxy itself.
`MemoryConnector::connect_through_proxy` runs the same reader and admission
stages on an in-memory listener.
The preface shares the TLS establishment deadline.
[PROXY protocol specification](https://www.haproxy.org/download/2.9/doc/proxy-protocol.txt)
