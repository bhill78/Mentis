//! One client connection: its requests, one at a time, each answered or forwarded.
//!
//! The order of what is decided is Python's. The head's refusals, then `/private/` (the front's
//! own, and decided before the table), then a method nothing answers, then `do_POST`'s refusal of
//! `Transfer-Encoding`, and only then the table. `GET <target>`, HTTP/0.9's form, has only the first
//! two here: everything else about it is Python's to answer, as the bare body it writes for one.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;

use super::activate::{self, Ended};
use super::answers::{self, Written};
use super::checks;
use super::door::{self, AbortedHold, Door};
use super::flights::{self, Got, Landed};
use super::forward::{self, Body, Forwarded};
use super::forwards::{self, Class};
use super::grants::GRANTS_PATH;
use super::head::{self, Head, HeadEnd, Line, Reads, Refusal, python_reads};
use super::lanes::Lane;
use super::latency::unnamed_route;
use super::owner;
use super::owner_http;
use super::probe;
use super::source;
use super::{Shared, say, secrets_match};
use crate::handlers::{self, Ask, Reply};
use crate::launch::{SECRET_HEADER, STOP_PATH};
use crate::route_table::Decision;

/// `send_response_only(CONTINUE)`.
const CONTINUE: &[u8] = b"HTTP/1.1 100 Continue\r\n\r\n";

/// How much of the client's bytes the front reads at a time while looking for a head.
const READ_AHEAD: usize = 16 * 1024;

enum Next {
    Another,
    End,
    /// `POST /private/mars` was taken: the connection is MARS's relay from here (M1).
    Relay(Arc<crate::mars::Link>),
    /// `POST /api/node/link` was taken: the connection is execution node `.0`'s link from here,
    /// opened with the token whose digest is `.1`.
    NodeLink(String, String),
    /// Past `SEND_BOUND`, with `SO_LINGER` 0 set: the socket closes, and only then does this go.
    Aborted(Box<AbortedHold>),
}

/// Serve a connection until it ends or the front stops. A stopping front finishes what it has
/// forwarded, and takes no new request even on a connection kept open from before.
pub async fn serve(client: TcpStream, peer: SocketAddr, shared: Arc<Shared>) {
    serve_on(client, peer, shared, false).await
}

/// A connection on the front's node-only listener (`MENTIS_NODE_LISTEN`, `front/mod.rs`): it
/// answers only what an execution node and the runs placed on it use -- the node link, pairing,
/// the release's node binaries, and the agent door `/api/worker` (a run's own grant) -- and
/// refuses everything else, so the owner's interface and its trusted-local authority stay on the
/// loopback listener alone.
pub async fn serve_nodes(client: TcpStream, peer: SocketAddr, shared: Arc<Shared>) {
    serve_on(client, peer, shared, true).await
}

/// Whether a request is one the node-only listener answers.
pub fn node_route(method: &str, path: &str) -> bool {
    (method == "POST" && (path == crate::mars::node::LINK_PATH || path == crate::mars::node::PAIR_PATH))
        || (method == "GET" && path.starts_with(crate::mars::node_update::BINARIES_PREFIX))
        || (method == "POST" && path == "/api/worker")
}

async fn serve_on(mut client: TcpStream, peer: SocketAddr, shared: Arc<Shared>, nodes_only: bool) {
    let _ = client.set_nodelay(true);
    let mut stopping = shared.stop_requested.subscribe();
    let mut buffer = Vec::new();
    let mut at_eof = false;
    loop {
        let Some(found) = read_head(&mut client, &mut buffer, &mut at_eof, &mut stopping).await
        else {
            return;
        };
        let in_flight = shared.begin();
        let mut still_unread = false;
        let next = match found {
            HeadEnd::RequestLineTooLong => {
                let answer = answers::refusal(&Refusal::RequestLineTooLong, false);
                let _ = client.write_all(&answer.bytes).await;
                shared.latency.record("refused", Duration::ZERO);
                Next::End
            }
            HeadEnd::At(end) => {
                let raw: Vec<u8> = buffer.drain(..end).collect();
                let started = Instant::now();
                let head = head::parse(raw);
                still_unread = head.declares_a_body();
                if nodes_only && !match &head.line {
                    Line::Plain { method, target, .. } => {
                        node_route(method, target.split('?').next().unwrap_or(target))
                    }
                    _ => false,
                } {
                    let body = "{\"error\": \"this port serves execution nodes only (the node link, pairing, node binaries and the agent door)\"}";
                    let answer = answers::send_json(404, body, still_unread, true);
                    let _ = client.write_all(&answer.bytes).await;
                    shared.latency.record("node-port:refused", started.elapsed());
                    drop(in_flight);
                    return;
                }
                let (next, route) = request(
                    &mut client,
                    peer,
                    head,
                    &mut buffer,
                    &shared,
                    &mut still_unread,
                )
                .await;
                shared.latency.record(&route, started.elapsed());
                next
            }
        };
        match next {
            Next::Another => {}
            Next::Relay(link) => {
                // A relay lasts as long as Python's connection: a stop doesn't wait for it.
                drop(in_flight);
                let mars = shared.mars.clone();
                let switched = format!(
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: {}\r\nConnection: Upgrade\r\n\r\n",
                    crate::mars::UPGRADE
                );
                if client.write_all(switched.as_bytes()).await.is_err() {
                    return;
                }
                let already = std::mem::take(&mut buffer);
                let (reader, writer) = client.into_split();
                mars.relay(link, reader, writer, already).await;
                return;
            }
            Next::NodeLink(node, digest) => {
                // A node's link lasts as long as its connection, as a relay does.
                drop(in_flight);
                let switched = format!(
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: {}\r\nConnection: Upgrade\r\n\r\n",
                    crate::mars::UPGRADE
                );
                if client.write_all(switched.as_bytes()).await.is_err() {
                    return;
                }
                let already = std::mem::take(&mut buffer);
                let (reader, writer) = client.into_split();
                let reader = std::io::Cursor::new(already).chain(reader);
                shared.mars.attach(&node, Some(digest), reader, writer);
                return;
            }
            Next::Aborted(aborted) => {
                // The close is the reset, and it comes before the locks go.
                drop(client);
                let AbortedHold { hold, id } = *aborted;
                if hold.is_some() {
                    drop(hold);
                    probe::trace(id, "released");
                }
                return;
            }
            Next::End if still_unread => {
                forward::linger(&mut client).await;
                return;
            }
            Next::End => {
                let _ = client.shutdown().await;
                return;
            }
        }
    }
}

/// Up to the end of a head, or `None` when the connection is over: the client has ended it, or the
/// front is stopping with no request in hand.
async fn read_head(
    client: &mut TcpStream,
    buffer: &mut Vec<u8>,
    at_eof: &mut bool,
    stopping: &mut watch::Receiver<bool>,
) -> Option<HeadEnd> {
    loop {
        if *stopping.borrow() {
            return None;
        }
        if let Some(found) = head::head_end(buffer, *at_eof) {
            return Some(found);
        }
        if *at_eof {
            return None;
        }
        let mut chunk = [0; READ_AHEAD];
        tokio::select! {
            _ = stopping.changed() => {}
            read = client.read(&mut chunk) => match read {
                Ok(0) => {
                    *at_eof = true;
                    if buffer.is_empty() {
                        return None;
                    }
                }
                Ok(got) => buffer.extend_from_slice(&chunk[..got]),
                Err(_) => return None,
            },
        }
    }
}

/// One request. Returns what the connection does next and the name its time is filed under, and
/// leaves `still_unread` saying whether the body it declares has all been read.
async fn request(
    client: &mut TcpStream,
    peer: SocketAddr,
    head: Head,
    buffer: &mut Vec<u8>,
    shared: &Shared,
    still_unread: &mut bool,
) -> (Next, String) {
    if matches!(head.line, Line::Empty) {
        return (Next::End, "refused".into());
    }
    // Anything but a read, in hand: no forwarded read sent before it ends is shared after it.
    let is_read = match &head.line {
        Line::Plain { method, .. } => method == "GET" || method == "HEAD",
        Line::Bare { .. } => true,
        Line::Odd | Line::Empty => false,
    };
    let _other = (!is_read).then(|| shared.flights.other_in_hand());
    let (method, target) = match &head.line {
        Line::Plain { method, target, .. } => (method.clone(), target.clone()),
        Line::Bare { target } if python_reads(target) == Reads::Private => {
            let answer = match &head.refusal {
                Some(refusal) => answers::refusal(refusal, false),
                None => answers::no_such_surface(head.body_goes_unread("GET")),
            };
            if !head.has_value("Transfer-Encoding") {
                discard(client, buffer, &head, still_unread).await;
            }
            let answer = answers::for_http_0_9(answer);
            return (give(client, answer).await, "private".into());
        }
        // An exposed front's API read carries no session in HTTP/0.9, which has no headers.
        Line::Bare { target }
            if shared.owner.is_some()
                && owner::read_gated("GET", target.split('?').next().unwrap_or(target)) =>
        {
            let answer = answers::for_http_0_9(answers::owner_required(false));
            return (give(client, answer).await, "refused".into());
        }
        _ => {
            let next = send_on(client, peer, &head, buffer, shared, true, still_unread).await;
            return (next, "forwarded:other".into());
        }
    };
    let path = target.split('?').next().unwrap_or(&target).to_owned();
    let client_closes = head.client_asked_to_close();

    if let Some(refusal) = &head.refusal {
        // Line limits stop Python before it has looked at `Expect`, and the rest come after.
        let limit = matches!(
            refusal,
            Refusal::HeaderLineTooLong | Refusal::TooManyHeaders
        );
        if !limit && head.expects_continue() {
            let _ = client.write_all(CONTINUE).await;
        }
        let answer = answers::refusal(refusal, method == "HEAD");
        return (give(client, answer).await, "refused".into());
    }

    let body_unread = head.body_goes_unread(&method);

    // EXECUTION NODES, only where configured (`MENTIS_NODE_LINKS=1`): otherwise these paths are
    // answered exactly as before, by what follows.
    if let Some(links) = shared.mars.node_links() {
        if method == "POST" && path == crate::mars::node::LINK_PATH {
            let (answer, next) = node_link(peer, &head, &links);
            return match next {
                Some(next) => (next, "node-link".into()),
                None => (give(client, answer).await, "node-link:refused".into()),
            };
        }
        if method == "GET"
            && let Some(rest) = path.strip_prefix(crate::mars::node_update::BINARIES_PREFIX)
        {
            return match node_binary(peer, &head, &links, rest) {
                Ok((file, length)) => {
                    let next = stream_file(client, &file, length, client_closes).await;
                    (next, "node-binaries".into())
                }
                Err(answer) => (give(client, answer).await, "node-binaries:refused".into()),
            };
        }
        if method == "POST" && path == crate::mars::node::PAIR_PATH {
            let answer = node_pair(client, peer, &head, buffer, still_unread, &links).await;
            return (give(client, answer).await, "node-pair".into());
        }
        if path.starts_with("/private/node")
            && peer.ip().to_canonical().is_loopback()
            && secrets_match(head.get(SECRET_HEADER).unwrap_or(""), &shared.secret)
        {
            let answer = node_private(&method, &target, shared, &links).await;
            return (give(client, answer).await, "private".into());
        }
    }

    if python_reads(&target) == Reads::Private {
        if method == "POST"
            && path == GRANTS_PATH
            && peer.ip().to_canonical().is_loopback()
            && secrets_match(head.get(SECRET_HEADER).unwrap_or(""), &shared.secret)
        {
            let answer = door::push(client, &head, buffer, still_unread, shared).await;
            return (give(client, answer).await, "private".into());
        }
        if method == "POST"
            && path == super::write_door::WRITE_PATH
            && peer.ip().to_canonical().is_loopback()
            && secrets_match(head.get(SECRET_HEADER).unwrap_or(""), &shared.secret)
            && let Some(door) = &shared.write_door
        {
            let answer = super::write_door::serve(client, &head, buffer, still_unread, door).await;
            return (give(client, answer).await, "write".into());
        }
        if method == "POST"
            && path == super::dispatch::PATH
            && peer.ip().to_canonical().is_loopback()
            && secrets_match(head.get(SECRET_HEADER).unwrap_or(""), &shared.secret)
            && shared.native_dispatch()
        {
            let answer = super::dispatch::answer(client, &head, buffer, still_unread, shared).await;
            return (give(client, answer).await, "native-dispatch".into());
        }
        if method == "POST"
            && path == crate::mars::RELAY_PATH
            && peer.ip().to_canonical().is_loopback()
            && secrets_match(head.get(SECRET_HEADER).unwrap_or(""), &shared.secret)
            && head
                .get("Upgrade")
                .is_some_and(|asked| asked.eq_ignore_ascii_case(crate::mars::UPGRADE))
            && head.content_length_if_framed() == 0
        {
            return match shared.mars.link().await {
                Ok(link) => (Next::Relay(link), "mars-relay".into()),
                Err(why) => {
                    say(&format!("relay refused: {why}"));
                    let body = format!("{{\"error\": {}}}", answers::json_string(&why));
                    (give(client, answers::send_json(503, &body, true, true)).await, "private".into())
                }
            };
        }
        let answer = private(&head, &method, &path, peer, body_unread, shared).await;
        let has_te = head.has_value("Transfer-Encoding");
        if head.expects_continue() {
            let _ = client.write_all(CONTINUE).await;
        }
        if answer.closes && !has_te {
            discard(client, buffer, &head, still_unread).await;
        }
        return (give(client, answer).await, "private".into());
    }

    if !matches!(method.as_str(), "GET" | "POST" | "OPTIONS") {
        if head.expects_continue() {
            let _ = client.write_all(CONTINUE).await;
        }
        discard(client, buffer, &head, still_unread).await;
        let answer = answers::unsupported_method(&method);
        return (give(client, answer).await, "refused".into());
    }

    // AN EXPOSED FRONT'S READS ARE THE OWNER'S (`owner.rs`): checked before any route, owned
    // or forwarded, answers. The Host check keeps its place in front of it.
    if let Some(gate) = &shared.owner
        && owner::read_gated(&method, &path)
        && !gate.admits(&head)
    {
        let host = head.get("Host");
        let answer = if checks::host_allowed(host, &shared.allowed_hosts) {
            answers::owner_required(body_unread)
        } else {
            answers::refused_host(host, body_unread)
        };
        return (give(client, answer).await, "refused".into());
    }

    if method == "POST" && head.has_value("Transfer-Encoding") {
        if head.expects_continue() {
            let _ = client.write_all(CONTINUE).await;
        }
        let host = head.get("Host");
        let answer = if checks::host_allowed(host, &shared.allowed_hosts) {
            answers::transfer_encoding_refused()
        } else {
            answers::refused_host(host, true)
        };
        return (give(client, answer).await, "refused".into());
    }

    // A WRITE FROM ANOTHER ORIGIN, refused before anything else is looked at, as Python's
    // `do_POST` refuses it (`_refused_origin`), at every door the front answers itself.
    if method == "POST"
        && owner_http::owns(&method, &path)
        && let Some(answer) = refused_origin(&head, shared, body_unread)
    {
        return (give(client, answer).await, "refused".into());
    }

    // Owner login and first-run setup belong to the Rust process, not to the Brain route table.
    // They stay available in both compatibility and Python-free releases.
    if owner_http::owns(&method, &path) {
        if head.expects_continue() {
            let _ = client.write_all(CONTINUE).await;
        }
        return match owner_http::answer(
            client,
            &head,
            &method,
            &path,
            buffer,
            still_unread,
            shared,
            client_closes,
        )
        .await
        {
            owner_http::Ended::Answered(answer) => {
                (give(client, answer).await, "owner-auth:answered".into())
            }
            owner_http::Ended::ClientGone => (Next::End, "owner-auth:client gone".into()),
        };
    }

    // The job queue (`jobs.rs`): what is queued and running where, and what each node declares.
    if method == "GET" && shared.native_dispatch() && path == super::jobs::VIEW_PATH {
        let body = super::jobs::view(shared);
        let answer = answers::send_json(200, &body.to_string(), false, true);
        return (give(client, answer).await, "native-jobs".into());
    }

    if method == "GET" && shared.native_dispatch() && path == super::dispatch::POLICY_PATH {
        let answer = super::dispatch::answer_policy_read(shared).await;
        return (give(client, answer).await, "native-capacity-policy".into());
    }

    if method == "GET"
        && shared.native_dispatch()
        && let Some(run) = super::dispatch::execution_run(&path)
    {
        let answer = super::dispatch::answer_execution_read(run, shared).await;
        return (give(client, answer).await, "native-run-execution".into());
    }

    if method == "POST" && shared.native_dispatch() && super::dispatch::control_path(&path) {
        if let Some(why) = owner::origin_refusal(
            &head,
            shared.owner.is_some(),
            shared.owner_public_origin.as_deref(),
            |host| checks::host_allowed(Some(host), &shared.allowed_hosts),
        ) {
            let body = serde_json::json!({"error": why, "kind": "PermissionError"});
            let answer = answers::send_json(403, &body.to_string(), body_unread, true);
            return (give(client, answer).await, "refused".into());
        }
        if !shared.owner_write.admits_write(&head) {
            let answer = answers::owner_required(body_unread);
            return (give(client, answer).await, "refused".into());
        }
        if head.expects_continue() {
            let _ = client.write_all(CONTINUE).await;
        }
        let answer =
            super::dispatch::answer_control(client, &head, &path, buffer, still_unread, shared)
                .await;
        return (give(client, answer).await, "native-stop".into());
    }

    // Native live reads are observers of the bounded drain. A read that finds its deadline passed
    // owns the one durable release pass before the working/activity projection is rendered.
    if method == "GET"
        && shared.native_dispatch()
        && matches!(path.as_str(), "/api/working" | "/api/activity" | "/api/server")
        && shared.native_drain.read().1.is_some()
        && let Some(writer) = shared.writer()
            && let Err(error) =
                super::dispatch::release_held(shared, writer, "passed its bound").await
            {
                say(&format!("native held-dispatch release failed: {error}"));
            }

    // The table decides on the path as sent, and a target Python would have to read for itself
    // (`//x`, an absolute URL) is Python's to read. Multipart and the like are Python's whatever
    // the table says. Only a GET is ever answered here, and `POST /api/worker` and a Magnet's activation
    // by their doors, and the ordinary Record-only post by its exact body owner: nothing else here
    // reads a request's body.
    let table = shared.table.current();
    let decision = if path.starts_with('/') && !path.starts_with("//") && !head.only_python_can_say
    {
        table.decide(&method, &path)
    } else {
        Decision::Python { rule: None }
    };
    // A RETIRED PYTHON HANDLER is absent only where this front answers that route natively as
    // configured (`forwards::retired_route_answered_here`); otherwise Python answers as before.
    let python_handler = table.python_upstream()
        && (table.python_handler(&method, &path)
            || !matches!(decision, Decision::Rust { handler }
                if shared.answers_retired_route(handler)));
    let filed = match &decision {
        _ if path == "/api/worker" => unnamed_route(&path).to_owned(),
        Decision::Rust { handler } => (*handler).to_owned(),
        Decision::Python { rule: Some(rule) } => (*rule).to_owned(),
        Decision::Python { rule: None } => unnamed_route(&path).to_owned(),
        Decision::Unavailable { capability } => (*capability).to_owned(),
    };
    if let Decision::Unavailable { capability } = decision {
        if head.expects_continue() {
            let _ = client.write_all(CONTINUE).await;
        }
        if !head.has_value("Transfer-Encoding") {
            discard(client, buffer, &head, still_unread).await;
        }
        let answer = answers::capability_unavailable(capability, body_unread);
        return (give(client, answer).await, format!("{filed}:unavailable"));
    }
    // The same first check for a POST this front answers natively (Python makes it for the rest).
    if method == "POST"
        && (matches!(decision, Decision::Rust { .. })
            || path == super::session_door::PATH
            || path == super::session_door::END_PATH)
        && let Some(answer) = refused_origin(&head, shared, body_unread)
    {
        return (give(client, answer).await, format!("{filed}:refused"));
    }
    if method == "POST"
        && (path == super::session_door::PATH || path == super::session_door::END_PATH)
        && shared.writes("session_grant")
    {
        let ended = super::session_door::answer(
            client,
            &head,
            &target,
            buffer,
            still_unread,
            shared,
            client_closes,
        )
        .await;
        return match ended {
            Door::Answered { closes } => (
                if closes { Next::End } else { Next::Another },
                "session_grant:answered".to_owned(),
            ),
            Door::ClientGone => (Next::End, "session_grant:client gone".to_owned()),
            Door::Aborted(aborted) => (Next::Aborted(aborted), "session_grant:aborted".to_owned()),
            Door::Busy(why) => {
                shared.forwards.busy(Lane::Agent);
                discard(client, buffer, &head, still_unread).await;
                let answer = answers::busy_writing(flights::RETRY_AFTER_S);
                (give(client, answer).await, format!("session_grant:busy:rust:{why}"))
            }
            Door::Forward(why) => {
                let class = forwards::of_door(why);
                if let Some(next) = terminal_compat(
                    client, &head, buffer, still_unread, python_handler, class, why,
                ).await {
                    return (next, format!("{filed}:unsupported:{why}"));
                }
                shared.forwards.forwarded(class);
                probe::trace(0, &format!("session-forward:{why}"));
                let next = send_on(
                    client,
                    peer,
                    &head,
                    buffer,
                    shared,
                    client_closes,
                    still_unread,
                )
                .await;
                (next, format!("{filed}:{}:{why}", class.label()))
            }
        };
    }
    // A DETACHED HELPER'S REPORT: its one-time token is its authority. Taken here only where this
    // front starts what it resumes.
    if method == "POST"
        && shared.writes("detached_report")
        && shared.native_dispatch()
        && let Some(operation) = super::detached_door::operation_of(&path)
    {
        let ended = super::detached_door::answer(
            client,
            &head,
            &target,
            operation,
            buffer,
            still_unread,
            shared,
            client_closes,
        )
        .await;
        return match ended {
            Door::Answered { closes } => (
                if closes { Next::End } else { Next::Another },
                "detached_report:answered".to_owned(),
            ),
            Door::ClientGone => (Next::End, "detached_report:client gone".to_owned()),
            Door::Aborted(aborted) => {
                (Next::Aborted(aborted), "detached_report:aborted".to_owned())
            }
            Door::Busy(why) => {
                shared.forwards.busy(Lane::Agent);
                discard(client, buffer, &head, still_unread).await;
                let answer = answers::busy_writing(flights::RETRY_AFTER_S);
                (
                    give(client, answer).await,
                    format!("detached_report:busy:rust:{why}"),
                )
            }
            Door::Forward(why) => {
                let class = forwards::of_door(why);
                if let Some(next) = terminal_compat(
                    client, &head, buffer, still_unread, python_handler, class, why,
                ).await {
                    return (next, format!("{filed}:unsupported:{why}"));
                }
                shared.forwards.forwarded(class);
                probe::trace(0, &format!("detached-report-forward:{why}"));
                let next = send_on(
                    client,
                    peer,
                    &head,
                    buffer,
                    shared,
                    client_closes,
                    still_unread,
                )
                .await;
                (next, format!("{filed}:{}:{why}", class.label()))
            }
        };
    }
    if let Decision::Rust { handler: "worker" } = decision
        && method == "POST"
        && path == "/api/worker"
    {
        let ended = door::answer(
            client,
            &head,
            &target,
            buffer,
            still_unread,
            shared,
            client_closes,
        )
        .await;
        return match ended {
            Door::Answered { closes } => (
                if closes { Next::End } else { Next::Another },
                format!("{filed}:answered"),
            ),
            Door::ClientGone => (Next::End, format!("{filed}:client gone")),
            Door::Aborted(aborted) => (Next::Aborted(aborted), format!("{filed}:aborted")),
            Door::Busy(why) => {
                // Rust owns it and couldn't do it just now: told so, never forwarded.
                shared.forwards.busy(Lane::Agent);
                discard(client, buffer, &head, still_unread).await;
                let answer = if why == super::door::WRITER_BUSY {
                    answers::busy_writing(flights::RETRY_AFTER_S)
                } else {
                    answers::busy_reading(flights::RETRY_AFTER_S)
                };
                (give(client, answer).await, format!("{filed}:busy:rust:{why}"))
            }
            Door::Forward(why) => {
                let class = forwards::of_door(why);
                // A REASON RETIRED AT THIS DOOR is answered here even with Python attached
                // (`docs/rust/PY-RETIREMENT.md`); one met before the op is read, only where this
                // front names every family the door writes.
                let python_handler = python_handler
                    && !forwards::retired_at_worker(why, door::names_every_family(shared));
                if let Some(next) = terminal_compat(
                    client, &head, buffer, still_unread, python_handler, class, why,
                ).await {
                    return (next, format!("{filed}:unsupported:{why}"));
                }
                shared.forwards.forwarded(class);
                probe::trace(0, &format!("door-forward:{why}"));
                // THE GRANT BRIDGE, COUNTED: a forward that hands Python a native run's grant
                // (`X-Mentis-Native-Grant`) is filed `:granted`, so its retirement can be measured.
                let granted = if handed_over(&head, shared).is_some() { ":granted" } else { "" };
                // In the agents' lane: a place in Python's hands, or a sure "nothing was done".
                let Some(_place) = shared.flights.lanes().admit(Lane::Agent).await else {
                    discard(client, buffer, &head, still_unread).await;
                    let answer = answers::busy_for_agent(flights::RETRY_AFTER_S);
                    return (give(client, answer).await, format!("{filed}:busy"));
                };
                let next = send_on(
                    client,
                    peer,
                    &head,
                    buffer,
                    shared,
                    client_closes,
                    still_unread,
                )
                .await;
                (next, format!("{filed}:{}:{why}{granted}", class.label()))
            }
        };
    }
    if let Decision::Rust { handler } = decision
        && handler == activate::HANDLER
        && method == "POST"
        && let Some(route) = handlers::find(handler)
        && let Some(magnet) = activate::segment(&path)
    {
        if head.expects_continue() {
            let _ = client.write_all(CONTINUE).await;
        }
        let refused = door_refuses(route.door, &head, &method, &path, body_unread, shared)
            .or_else(|| activate::body_refused(&head));
        if let Some(answer) = refused {
            discard(client, buffer, &head, still_unread).await;
            return (give(client, answer).await, filed);
        }
        let ended = activate::activate(
            client,
            &head,
            magnet,
            buffer,
            still_unread,
            shared,
            client_closes,
        )
        .await;
        return match ended {
            Ended::Answered(answer) => (give(client, answer).await, filed),
            Ended::ClientGone => (Next::End, format!("{filed}:client gone")),
        };
    }
    if let Decision::Rust { handler } = decision
        && matches!(
            handler,
            "source-plan"
                | "source-sweep"
                | "source-revise-sweep"
                | "source-run"
                | "source-list"
                | "source-collection"
                | "source-run-cancel"
                | "source-bind"
                | "source-unbind"
                | "source-declare"
        )
        && let Some(route) = handlers::find(handler)
    {
        if let Some(answer) = door_refuses(route.door, &head, &method, &path, body_unread, shared) {
            if head.expects_continue() {
                let _ = client.write_all(CONTINUE).await;
            }
            if !head.has_value("Transfer-Encoding") {
                discard(client, buffer, &head, still_unread).await;
            }
            return (give(client, answer).await, filed);
        }
        let ended = if method == "GET" && handler == "source-run" {
            source::get_run(shared, &path, client_closes)
        } else if method == "GET" && matches!(handler, "source-list" | "source-collection") {
            source::get_overview(shared, &path, client_closes).await
        } else if method == "POST"
            && matches!(
                handler,
                "source-plan"
                    | "source-sweep"
                    | "source-revise-sweep"
                    | "source-run-cancel"
                    | "source-bind"
                    | "source-unbind"
                    | "source-declare"
            )
        {
            if !shared.owner_write.admits_write(&head) {
                if head.expects_continue() {
                    let _ = client.write_all(CONTINUE).await;
                }
                discard(client, buffer, &head, still_unread).await;
                return (
                    give(client, answers::owner_required(false)).await,
                    format!("{filed}:refused"),
                );
            }
            if head.expects_continue() {
                let _ = client.write_all(CONTINUE).await;
            }
            if handler == "source-run-cancel" {
                source::cancel(
                    client,
                    &head,
                    &target,
                    &path,
                    buffer,
                    still_unread,
                    shared,
                    client_closes,
                )
                .await
            } else {
                source::post(
                    client,
                    &head,
                    &target,
                    &path,
                    buffer,
                    still_unread,
                    shared,
                    client_closes,
                )
                .await
            }
        } else {
            source::Ended::NotOwned
        };
        match ended {
            source::Ended::Answered(answer) => return (give(client, answer).await, filed),
            source::Ended::ClientGone => return (Next::End, format!("{filed}:client gone")),
            source::Ended::NotOwned => {
                let class = Class::Compat;
                if let Some(next) = terminal_compat(
                    client, &head, buffer, still_unread, python_handler, class, "case",
                ).await {
                    return (next, format!("{filed}:unsupported:case"));
                }
                shared.forwards.forwarded(class);
                let next = send_on(
                    client,
                    peer,
                    &head,
                    buffer,
                    shared,
                    client_closes,
                    still_unread,
                )
                .await;
                return (next, format!("{filed}:{}:case", class.label()));
            }
        }
    }
    if let Decision::Rust { handler } = decision
        && matches!(
            handler,
            "record-only-post"
                | "record-only-post-compat"
                | "conversation-turns"
                | "conversation-turns-compat"
                | "conversation-participants"
                | "conversation-participants-compat"
                | "conversation-instructions"
                | "conversation-instructions-compat"
                | "participant-rename"
                | "participant-rename-compat"
                | "participant-runtime-default"
                | "participant-runtime-default-compat"
                | "participant-designated-persona"
                | "participant-designated-persona-compat"
                | "personas-create"
                | "personas-create-compat"
                | "suitability-new"
                | "suitability-new-compat"
                | "suitability-decide"
                | "suitability-decide-compat"
                | "governance-arrive"
                | "governance-arrive-compat"
                | "entry-governance"
                | "entry-governance-compat"
                | "ladder-summaries"
                | "ladder-summaries-compat"
                | "ladder-summary"
                | "ladder-summary-compat"
                | "entry-write"
                | "entry-write-compat"
                | "entry-delete"
                | "entry-delete-compat"
                | "entry-dispute"
                | "entry-dispute-compat"
                | "entry-derive-from"
                | "entry-derive-from-compat"
                | "entry-draw-on"
                | "entry-draw-on-compat"
                | "entry-edit"
                | "entry-edit-compat"
                | "entry-place"
                | "entry-place-compat"
                | "entry-propose-supersession"
                | "entry-propose-supersession-compat"
                | "entry-request-adoption"
                | "entry-request-adoption-compat"
                | "entry-revise"
                | "entry-revise-compat"
                | "entry-support"
                | "entry-support-compat"
                | "entry-unplace"
                | "entry-unplace-compat"
                | "entry-withdraw-challenge"
                | "entry-withdraw-challenge-compat"
                | "fluid-post-command"
                | "fluid-post-command-compat"
                | "fluid-reaction-withdraw"
                | "fluid-reaction-withdraw-compat"
                | "response-set-open"
                | "response-set-open-compat"
                | "response-set-ready"
                | "response-set-ready-compat"
                | "response-set-send-back"
                | "response-set-send-back-compat"
                | "response-set-answers"
                | "response-set-answers-compat"
                | "response-set-own-words"
                | "response-set-own-words-compat"
                | "response-set-show"
                | "response-set-show-compat"
                | "response-set-start-new"
                | "response-set-start-new-compat"
                | "response-set-move"
                | "response-set-move-compat"
                | "interpretation-confirm"
                | "interpretation-confirm-compat"
                | "interpretation-change"
                | "interpretation-change-compat"
                | "interpretation-decline"
                | "interpretation-decline-compat"
                | "timer-mark"
                | "timer-mark-compat"
                | "operation-void"
                | "api-anchors-create"
                | "api-anchors-create-compat"
                | "fluid-work-workflow"
                | "fluid-work-workflow-compat"
                | "conversation-open"
                | "conversation-open-compat"
                | "conversation-topics"
                | "conversation-topics-compat"
                | "fluid-conversation-open"
                | "fluid-conversation-open-compat"
                | "fluid-conversation-name"
                | "fluid-conversation-name-compat"
                | "fluid-conversation-archive"
                | "fluid-conversation-archive-compat"
                | "fluid-conversation-unarchive"
                | "fluid-conversation-unarchive-compat"
                | "fluid-conversation-trash"
                | "fluid-conversation-trash-compat"
                | "fluid-conversation-restore"
                | "fluid-conversation-restore-compat"
                | "fluid-conversation-delete"
                | "fluid-conversation-delete-compat"
                | "fluid-conversation-cleanup"
                | "fluid-conversation-cleanup-compat"
                | "fluid-conversation-members"
                | "fluid-conversation-members-compat"
                | "fluid-conversation-group"
                | "fluid-conversation-group-compat"
                | "fluid-needs-progress"
        )
        && method == "POST"
        && (path == "/fluid/api/posts"
            || handler.starts_with("conversation-")
            || handler.starts_with("participant-")
            || handler.starts_with("personas-create")
            || handler.starts_with("suitability-")
            || handler.starts_with("governance-arrive")
            || handler.starts_with("entry-governance")
            || handler.starts_with("ladder-summar")
            || handler.starts_with("entry-")
            || handler.starts_with("fluid-")
            || handler.starts_with("response-set-")
            || handler.starts_with("interpretation-")
            || handler.starts_with("timer-mark")
            || handler == "operation-void"
            || handler.starts_with("api-anchors-create"))
    {
        let participants = handler.starts_with("conversation-participants");
        let persona_write = handler.starts_with("personas-create")
            || handler.starts_with("conversation-instructions")
            || handler.starts_with("participant-");
        let anchors_create = handler.starts_with("api-anchors-create");
        let work_workflow = handler.starts_with("fluid-work-workflow");
        let governance = handler.starts_with("suitability-")
            || handler.starts_with("governance-arrive")
            || handler.starts_with("ladder-summar")
            || handler.starts_with("entry-");
        let door = if handler.starts_with("conversation-")
            || handler.starts_with("participant-")
            || handler.starts_with("personas-create")
            || governance
            || handler == "operation-void"
            || handler.starts_with("timer-mark")
            || anchors_create
        {
            handlers::Door::Api
        } else {
            handlers::Door::FluidPost
        };
        if let Some(answer) = door_refuses(door, &head, &method, &path,
                                           body_unread, shared) {
            if head.expects_continue() { let _ = client.write_all(CONTINUE).await; }
            if !head.has_value("Transfer-Encoding") {
                discard(client, buffer, &head, still_unread).await;
            }
            return (give(client, answer).await, filed);
        }
        if !shared.owner_write.admits_write(&head) {
            if head.expects_continue() { let _ = client.write_all(CONTINUE).await; }
            discard(client, buffer, &head, still_unread).await;
            return (give(client, answers::owner_required(false)).await,
                    format!("{filed}:refused"));
        }
        let core = matches!(
            handler,
            "record-only-post"
                | "conversation-turns"
                | "conversation-participants"
                | "fluid-post-command"
                | "fluid-reaction-withdraw"
                | "response-set-open"
                | "response-set-ready"
                | "response-set-send-back"
                | "response-set-answers"
                | "response-set-own-words"
                | "response-set-show"
                | "response-set-start-new"
                | "response-set-move"
                | "interpretation-confirm"
                | "interpretation-change"
                | "interpretation-decline"
                | "timer-mark"
                | "operation-void"
                | "entry-governance"
                | "api-anchors-create"
                | "fluid-work-workflow"
                | "conversation-open"
                | "conversation-topics"
                | "fluid-conversation-open"
                | "fluid-conversation-name"
                | "fluid-conversation-archive"
                | "fluid-conversation-unarchive"
                | "fluid-conversation-trash"
                | "fluid-conversation-restore"
                | "fluid-conversation-delete"
                | "fluid-conversation-cleanup"
                | "fluid-conversation-members"
                | "fluid-conversation-group"
                | "fluid-needs-progress"
        ) || ((governance || persona_write) && !handler.ends_with("-compat"));
        let ended = if handler == "fluid-needs-progress" {
            super::needs_progress::post(client, &head, &target, buffer, still_unread, shared,
                                        client_closes).await
        } else if handler == "operation-void" || handler.starts_with("timer-mark") {
            super::owner_operations::post(client, &head, &target, buffer, still_unread, shared,
                                          client_closes).await
        } else if persona_write {
            let family = if handler.starts_with("participant-") {
                "participants"
            } else {
                "governance"
            };
            super::persona::post(client, &head, &target, buffer, still_unread, shared,
                                 client_closes, core, family).await
        } else if governance {
            super::governance::post(client, &head, &target, buffer, still_unread, shared,
                                     client_closes, core).await
        } else if participants {
            super::participants::post(client, &head, &target, buffer, still_unread, shared,
                                      client_closes, core).await
        } else if anchors_create {
            super::post::create_anchor(client, &head, buffer, still_unread, shared,
                                       client_closes, core).await
        } else if work_workflow {
            super::post::work_workflow(client, &head, &target, buffer, still_unread, shared,
                                       client_closes, core).await
        } else {
            super::post::post(client, &head, &target, buffer, still_unread, shared,
                              client_closes, core).await
        };
        match ended {
            super::post::Ended::Answered(answer) => return (give(client, answer).await, filed),
            super::post::Ended::ClientGone =>
                return (Next::End, format!("{filed}:client gone")),
            super::post::Ended::NotOwned if core => {
                discard(client, buffer, &head, still_unread).await;
                let capability = if handler == "fluid-needs-progress" {
                    "needs-progress-shape"
                } else if handler == "operation-void" {
                    "operation-void-shape"
                } else if handler == "timer-mark" {
                    "timer-mark-shape"
                } else if persona_write {
                    if handler.starts_with("participant-") {
                        "participant-shape"
                    } else {
                        "governance-write-shape"
                    }
                } else if governance {
                    "governance-write-shape"
                } else if participants {
                    "participant-shape"
                } else if anchors_create {
                    "anchor-shape"
                } else if work_workflow {
                    "work-workflow-shape"
                } else if handler.starts_with("conversation-open")
                    || handler.starts_with("conversation-topics")
                    || handler.starts_with("fluid-conversation-")
                {
                    "conversation-command-shape"
                } else {
                    "record-only-post-shape"
                };
                let answer = answers::capability_unavailable(capability, body_unread);
                return (give(client, answer).await, format!("{filed}:unavailable"));
            }
            super::post::Ended::NotOwned => {
                if let Some(next) = terminal_compat(
                    client, &head, buffer, still_unread, python_handler, Class::Compat, "case",
                ).await {
                    return (next, format!("{filed}:unsupported:case"));
                }
                shared.forwards.forwarded(Class::Compat);
                let next = send_on(client, peer, &head, buffer, shared, client_closes,
                                   still_unread).await;
                return (next, format!("{filed}:compat:case"));
            }
        }
    }
    if let Decision::Rust { handler } = decision
        && matches!(handler, "artifact-stage" | "artifact-stage-compat")
        && method == "POST"
        && path == super::stage::PATH
    {
        let core = handler == "artifact-stage";
        let ended = super::stage::post(client, &head, buffer, still_unread, shared,
                                       client_closes, core).await;
        match ended {
            super::post::Ended::Answered(answer) => return (give(client, answer).await, filed),
            super::post::Ended::ClientGone =>
                return (Next::End, format!("{filed}:client gone")),
            super::post::Ended::NotOwned if core => {
                discard(client, buffer, &head, still_unread).await;
                let answer = answers::capability_unavailable("artifact-stage-shape", body_unread);
                return (give(client, answer).await, format!("{filed}:unavailable"));
            }
            super::post::Ended::NotOwned => {
                if let Some(next) = terminal_compat(
                    client, &head, buffer, still_unread, python_handler, Class::Compat, "case",
                ).await {
                    return (next, format!("{filed}:unsupported:case"));
                }
                shared.forwards.forwarded(Class::Compat);
                let next = send_on(client, peer, &head, buffer, shared, client_closes,
                                   still_unread).await;
                return (next, format!("{filed}:compat:case"));
            }
        }
    }
    if let Decision::Rust { handler } = decision
        && matches!(handler, "magnet-perspective-create" | "magnet-perspective-selected" | "magnet-perspective-write")
        && method == "POST"
        && let Some(route) = handlers::find(handler)
    {
        if let Some(answer) = door_refuses(route.door, &head, &method, &path, body_unread, shared) {
            if head.expects_continue() {
                let _ = client.write_all(CONTINUE).await;
            }
            if !head.has_value("Transfer-Encoding") {
                discard(client, buffer, &head, still_unread).await;
            }
            return (give(client, answer).await, filed);
        }
        if !shared.owner_write.admits_write(&head) {
            if head.expects_continue() {
                let _ = client.write_all(CONTINUE).await;
            }
            discard(client, buffer, &head, still_unread).await;
            return (
                give(client, answers::owner_required(false)).await,
                format!("{filed}:refused"),
            );
        }
        if head.expects_continue() {
            let _ = client.write_all(CONTINUE).await;
        }
        match super::perspective::post(
            client, &head, &target, &path, buffer, still_unread, shared, client_closes,
        ).await {
            super::perspective::Ended::Answered(answer) => return (give(client, answer).await, filed),
            super::perspective::Ended::ClientGone => return (Next::End, format!("{filed}:client gone")),
            super::perspective::Ended::NotOwned => {
                if let Some(next) = terminal_compat(
                    client, &head, buffer, still_unread, python_handler, Class::Compat, "case",
                ).await {
                    return (next, format!("{filed}:unsupported:case"));
                }
                shared.forwards.forwarded(Class::Compat);
                let next = send_on(client, peer, &head, buffer, shared, client_closes, still_unread).await;
                return (next, format!("{filed}:compat:case"));
            }
        }
    }
    // `/api/server` speaks of this process, so it is answered here, behind the route's own door.
    // A table that leaves other reads to Python has one attached, whose own identity it is.
    if let Decision::Rust { handler } = decision
        && handler == super::server::HANDLER
        && method == "GET"
        && !matches!(table.decide("GET", "/api/-"), Decision::Python { .. })
        && let Some(route) = handlers::find(handler)
    {
        if head.expects_continue() {
            let _ = client.write_all(CONTINUE).await;
        }
        let answer = match door_refuses(route.door, &head, &method, &path, body_unread, shared) {
            Some(refused) => refused,
            None => {
                let draining = shared
                    .native_drain
                    .read()
                    .0
                    .draining
                    .as_ref()
                    .map(super::dispatch::public_drain)
                    .and_then(|drain| mentis_record::pyjson::loads(&drain.to_string()))
                    .unwrap_or(mentis_record::pyjson::Py::None);
                // An exposed server says only what a readiness probe needs before a login.
                let said = if shared.owner.as_ref().is_some_and(|gate| !gate.admits(&head)) {
                    shared.identity.probe(draining)
                } else {
                    shared.identity.answer(super::server::Now {
                        answers_at: &shared.native_via,
                        workspace: &shared.workspace,
                        brain: &shared.context.brain,
                        corpus_id: shared.context.record.corpus_id(),
                        draining,
                    })
                };
                answers::send_json(200, &said.dumps(), body_unread, client_closes)
            }
        };
        if answer.closes && !head.has_value("Transfer-Encoding") {
            discard(client, buffer, &head, still_unread).await;
        }
        return (give(client, answer).await, filed);
    }
    // `/api/capacity` asks MARS, so it is answered here, behind the route's own door.
    if let Decision::Rust { handler } = decision
        && handler == super::capacity::HANDLER
        && method == "GET"
        && shared.mars.configured()
        && let Some(route) = handlers::find(handler)
    {
        let refused = door_refuses(route.door, &head, &method, &path, body_unread, shared);
        if head.expects_continue() {
            let _ = client.write_all(CONTINUE).await;
        }
        let answer = match refused {
            Some(refused) => refused,
            None => {
                let body = shared.capacity.answer(&shared.mars);
                answers::send(200, "application/json", &body, body_unread, client_closes)
            }
        };
        if answer.closes && !head.has_value("Transfer-Encoding") {
            discard(client, buffer, &head, still_unread).await;
        }
        return (give(client, answer).await, filed);
    }
    // `/api/execution` reads MARS's catalogue (held as Python holds it), so it too is answered
    // here, behind the route's own door (`front::execution`).
    if let Decision::Rust { handler } = decision
        && handler == super::execution::HANDLER
        && method == "GET"
        && shared.mars.configured()
        && let Some(route) = handlers::find(handler)
    {
        let refused = door_refuses(route.door, &head, &method, &path, body_unread, shared);
        if head.expects_continue() {
            let _ = client.write_all(CONTINUE).await;
        }
        let answer = match refused {
            Some(refused) => refused,
            None => {
                let body = super::execution::answer(
                    &shared.execution,
                    &shared.capacity,
                    &shared.mars,
                    &shared.workspace,
                )
                .await;
                answers::send(200, "application/json", &body, body_unread, client_closes)
            }
        };
        if answer.closes && !head.has_value("Transfer-Encoding") {
            discard(client, buffer, &head, still_unread).await;
        }
        return (give(client, answer).await, filed);
    }
    if let Decision::Rust { handler } = decision
        && method == "GET"
        && let Some(route) = handlers::find(handler)
    {
        if let Some(answer) = door_refuses(route.door, &head, &method, &path, body_unread, shared) {
            if head.expects_continue() {
                let _ = client.write_all(CONTINUE).await;
            }
            if !head.has_value("Transfer-Encoding") {
                discard(client, buffer, &head, still_unread).await;
            }
            return (give(client, answer).await, filed);
        }
        if matches!(handler, "model-evidence" | "suitability")
            && !shared.owner_write.admits_write(&head)
        {
            if head.expects_continue() {
                let _ = client.write_all(CONTINUE).await;
            }
            if !head.has_value("Transfer-Encoding") {
                discard(client, buffer, &head, still_unread).await;
            }
            return (
                give(client, answers::owner_required(false)).await,
                format!("{filed}:refused"),
            );
        }
        let gone = Arc::new(AtomicBool::new(false));
        let ask = Ask {
            gone: gone.clone(),
            method,
            path: path.clone(),
            query: target
                .split_once('?')
                .map_or(String::new(), |(_, query)| query.to_owned()),
            headers: head
                .headers
                .iter()
                .map(|header| (header.name.clone(), header.value.clone()))
                .collect(),
        };
        let context = shared.context.clone();
        let answer = route.answer;
        // `/api/who/<id>` also says which runtimes MARS lists (`svc.runtime_names()`), read from
        // the held catalogue here, where it can be waited for.
        let runtimes_known = if handler == "record-who" && shared.mars.configured() {
            Some(shared.execution.runtime_names(&shared.mars).await)
        } else {
            None
        };
        // Assemble only observations already held by this front, after the registered door.
        // In particular, the catalogue and capacity accessors do not refresh or probe.
        let ops_live = if handler == "ops-board" {
            let draining = shared.native_drain.read().0.draining.as_ref()
                .map(super::dispatch::public_drain)
                .and_then(|d| mentis_record::pyjson::loads(&d.to_string()))
                .unwrap_or(mentis_record::pyjson::Py::None);
            let server = serde_json::from_str(&shared.identity.probe(draining).dumps()).ok();
            let capacity = shared.capacity.held_report();
            // The board shows quota as `GET /api/capacity` words it (used_fraction per live
            // window), from the same held reading: never a probe (D4).
            let capacity_view = shared.capacity.held_view();
            // A paired node's own label (no digest, no credential), as the owner named it (D5).
            let (paired, pairing_error) = match shared.mars.node_links().map(|links| links.paired_read()) {
                Some(Ok(rows)) => (rows, None),
                Some(Err(why)) => (Vec::new(), Some(why)),
                None => (Vec::new(), None),
            };
            let started = shared.identity.started_at();
            let labels: std::collections::HashMap<String, serde_json::Value> = paired
                .iter()
                .filter_map(|row| Some((row["node"].as_str()?.to_owned(), row["label"].clone())))
                .filter(|(_, label)| label.as_str().is_some_and(|l| !l.trim().is_empty()))
                .collect();
            let execution = shared.execution.held_backends().and_then(|backends| {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                    .map_or(0.0, |d| d.as_secs_f64());
                let view = crate::mars::runtime_catalogue::execution(
                    &backends, capacity.as_deref(), &shared.workspace.to_string_lossy(), now);
                serde_json::from_str(&view.dumps()).ok()
            });
            let known = shared.mars.known();
            let mut nodes: Vec<serde_json::Value> = known.iter().map(|(id, known)| {
                let facts = shared.mars.remote(id).and_then(|link| link.facts()).or(known.facts.clone());
                let label = labels.get(id).cloned().unwrap_or(serde_json::Value::Null);
                serde_json::json!({"node": id, "label": label, "linked": known.linked, "facts": facts,
                    "link": {"links": known.links, "linked_at": known.linked_at, "gone_at": known.gone_at, "owed": known.owed,
                        "server_started_at": started}})
            }).collect();
            // A node paired with this server that has not linked since this server started (MARS
            // knows only links since start) is still a machine the owner may need to act on:
            // listed with its pairing, never as linked and never as "never linked" (D-4, R2).
            for row in &paired {
                let Some(id) = row["node"].as_str() else { continue };
                if known.iter().any(|(k, _)| k == id) {
                    continue;
                }
                nodes.push(serde_json::json!({"node": id, "label": row["label"], "linked": false, "facts": null,
                    "link": {"not_linked_since_start": true, "server_started_at": started,
                        "paired_at": row["created"], "expires": row["expires"]}}));
            }
            // External activity, per machine, as held: this server's own (when configured) and
            // what each node's last hello carried (`mars/external`). Nothing is read here.
            let mut external = vec![match &shared.external_local {
                Some((_, held)) => {
                    let held = held.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
                    // Before its first read the key is left out: "unknown", not "not configured".
                    let mut row = serde_json::json!({"node": crate::mars::LOCAL,
                        "machine": "Mentis Server Host", "linked": true});
                    if let Some((at, report)) = held {
                        row["received_at"] = serde_json::json!(at);
                        row["external"] = report;
                    }
                    row
                }
                None => serde_json::json!({"node": crate::mars::LOCAL,
                    "machine": "Mentis Server Host", "linked": true, "external": null}),
            }];
            for (id, known) in shared.mars.known() {
                let facts = shared.mars.remote(&id).and_then(|link| link.facts());
                let mut row = serde_json::json!({"node": id, "linked": known.linked && facts.is_some()});
                if let Some(facts) = &facts {
                    row["machine"] = facts["label"].clone();
                    row["flavour"] = facts["flavour"].clone();
                    row["received_at"] = facts["received_at"].clone();
                    if let Some(carried) = facts.get("external") {
                        row["external"] = carried.clone();
                    }
                }
                external.push(row);
            }
            Some(handlers::ops_board::LiveSources {
                server, jobs: Some(super::jobs::view(shared)), execution,
                capacity: capacity_view,
                nodes: Some(nodes), pairing_error,
                external: Some(external),
            })
        } else { None };
        // A read Rust owns waits on Rust, within its lane's patience, and never on Python.
        let lane = Lane::of(&head, &path);
        let patience = shared.flights.lanes().read_patience(lane);
        let replied = if handler == super::artifact_serve::HANDLER {
            // Its headers are its own (`front::artifact_serve`): written here, not as a `Reply`.
            let task = tokio::task::spawn_blocking(move || {
                crate::pressure::within(patience, || {
                    super::artifact_serve::read(&context, &ask.path, &ask.query)
                })
            });
            match task.await {
                Ok(Ok(ready)) => {
                    if head.expects_continue() {
                        let _ = client.write_all(CONTINUE).await;
                    }
                    let answer = ready.written(body_unread, client_closes);
                    if answer.closes && !head.has_value("Transfer-Encoding") {
                        discard(client, buffer, &head, still_unread).await;
                    }
                    return (give(client, answer).await, filed);
                }
                Ok(Err(reply)) => reply,
                Err(panicked) => {
                    super::say(&format!("handler {handler} panicked: {panicked}"));
                    Reply::NotOwned
                }
            }
        } else {
            let task = tokio::task::spawn_blocking(move || {
                crate::pressure::within(patience, || match &runtimes_known {
                    Some(known) => handlers::who_knowing(&context, &ask, known.clone()),
                    None => match ops_live {
                        Some(live) => handlers::ops_board::answer_with_live(&context, &ask, live),
                        None => answer(&context, &ask),
                    },
                })
            });
            let joined = if handlers::WATCHES_ITS_CLIENT.contains(&handler) {
                until_it_leaves(client, task, &gone).await
            } else {
                task.await
            };
            joined.unwrap_or_else(|panicked| {
                super::say(&format!("handler {handler} panicked: {panicked}"));
                Reply::NotOwned
            })
        };
        if let Reply::Download {
            path,
            filename,
            length,
        } = replied
        {
            if head.expects_continue() {
                let _ = client.write_all(CONTINUE).await;
            }
            if body_unread && !head.has_value("Transfer-Encoding") {
                discard(client, buffer, &head, still_unread).await;
            }
            let next = stream_download(
                client,
                &path,
                length,
                &filename,
                body_unread || client_closes,
            )
            .await;
            let _ = tokio::fs::remove_file(&path).await;
            if let Some(parent) = path.parent() {
                let _ = tokio::fs::remove_dir(parent).await;
            }
            return (next, filed);
        }
        if let Reply::Answer {
            status,
            content_type,
            body,
        } = replied
        {
            if head.expects_continue() {
                let _ = client.write_all(CONTINUE).await;
            }
            let send = match route.door {
                handlers::Door::Document => answers::send_artifact,
                handlers::Door::PresentationPicture => answers::send_presentation_picture,
                _ => answers::send,
            };
            let answer = send(status, content_type, &body, body_unread, client_closes);
            if answer.closes && !head.has_value("Transfer-Encoding") {
                discard(client, buffer, &head, still_unread).await;
            }
            return (give(client, answer).await, filed);
        }
        let class = match replied {
            Reply::Busy => {
                // Too busy or slow within the lane's patience: told so, and never forwarded.
                shared.forwards.busy(lane);
                if head.expects_continue() {
                    let _ = client.write_all(CONTINUE).await;
                }
                if !head.has_value("Transfer-Encoding") {
                    discard(client, buffer, &head, still_unread).await;
                }
                let answer = answers::busy_reading(flights::RETRY_AFTER_S);
                return (
                    give(client, answer).await,
                    format!("{filed}:busy:rust:{}", lane.name()),
                );
            }
            Reply::Unavailable => Class::Availability,
            Reply::NotOwned | Reply::Answer { .. } | Reply::Download { .. } => Class::Compat,
        };
        if let Some(next) = terminal_compat(
            client, &head, buffer, still_unread, python_handler, class,
            if class == Class::Availability { "record" } else { "case" },
        ).await {
            return (next, format!("{filed}:unsupported:case"));
        }
        shared.forwards.forwarded(class);
        let reason = if class == Class::Availability { "record" } else { "case" };
        let (next, how) = send_on_shared(
            client,
            peer,
            &head,
            &target,
            buffer,
            shared,
            client_closes,
            still_unread,
        )
        .await;
        let filed = format!("{filed}:{}:{reason}", class.label());
        return match how {
            "forwarded" => (next, filed),
            how => (next, format!("{filed}:{how}")),
        };
    }
    let next = send_on(
        client,
        peer,
        &head,
        buffer,
        shared,
        client_closes,
        still_unread,
    )
    .await;
    (next, filed)
}

/// A handler's task, and word to it if the client leaves first: the end of its stream, or its socket
/// failing. Looks without reading, so bytes sent ahead stay for the next request. Bytes arriving mean
/// it's still there, and it isn't looked at again. Whichever, the task is seen through to its end: what
/// it holds goes back when it stops.
async fn until_it_leaves<T>(
    client: &TcpStream,
    mut task: tokio::task::JoinHandle<T>,
    gone: &AtomicBool,
) -> Result<T, tokio::task::JoinError> {
    let mut byte = [0; 1];
    tokio::select! {
        biased;
        done = &mut task => return done,
        looked = client.peek(&mut byte) => {
            if !matches!(looked, Ok(got) if got > 0) {
                gone.store(true, Ordering::Relaxed);
            }
        }
    }
    task.await
}

async fn private(
    head: &Head,
    method: &str,
    path: &str,
    peer: SocketAddr,
    body_unread: bool,
    shared: &Shared,
) -> Written {
    let from_this_machine = peer.ip().to_canonical().is_loopback();
    let presented = head.get(SECRET_HEADER).unwrap_or("");
    if method == "POST"
        && path == STOP_PATH
        && from_this_machine
        && secrets_match(presented, &shared.secret)
    {
        shared.stop_accepting().await;
        return answers::send_json(200, "{\"stopping\": true}", true, true);
    }
    answers::no_such_surface(body_unread)
}

/// `POST /api/node/link`: the node's token, checked whatever the peer (behind `tailscale serve` every
/// peer is loopback), from loopback or the tailnet only. Refused before `101`, or the link to take.
fn node_link(
    peer: SocketAddr,
    head: &Head,
    links: &crate::mars::links::Links,
) -> (Written, Option<Next>) {
    let refuse = |code: u16, why: &str| {
        let body = format!("{{\"error\": {}}}", answers::json_string(why));
        (answers::send_json(code, &body, head.content_length_if_framed() > 0, true), None)
    };
    if !crate::mars::node::loopback_or_tailnet(peer.ip()) {
        return refuse(
            403,
            "a node links over loopback (an SSH tunnel) or the tailnet, not in the clear",
        );
    }
    if !head
        .get("Upgrade")
        .is_some_and(|asked| asked.eq_ignore_ascii_case(crate::mars::UPGRADE))
        || head.content_length_if_framed() != 0
    {
        return refuse(400, "a node link is an Upgrade: mentis-acp with no body");
    }
    let token = head
        .get("Authorization")
        .and_then(|auth| {
            auth.get(..7)
                .filter(|scheme| scheme.eq_ignore_ascii_case("bearer "))
                .map(|_| auth[7..].trim())
        })
        .unwrap_or("");
    match links.admit(token) {
        Some(admitted) => {
            say(&format!("node {}: link admitted from {peer}", admitted.node));
            (
                answers::send_json(200, "{}", false, false),
                Some(Next::NodeLink(admitted.node, admitted.digest)),
            )
        }
        None => {
            say(&format!("node link refused from {peer}: no live node token"));
            refuse(401, "no live node token: pair this node (mentis-server node join)")
        }
    }
}

/// `GET /api/node/binaries/<platform>/<name>`: one file of the serving release's node binaries
/// (`mars/node_update.rs`), to a live node token, from loopback or the tailnet only.
fn node_binary(
    peer: SocketAddr,
    head: &Head,
    links: &crate::mars::links::Links,
    rest: &str,
) -> Result<(std::path::PathBuf, u64), Written> {
    let refuse = |code: u16, why: &str| {
        let body = format!("{{\"error\": {}}}", answers::json_string(why));
        answers::send_json(code, &body, head.content_length_if_framed() > 0, true)
    };
    if !crate::mars::node::loopback_or_tailnet(peer.ip()) {
        return Err(refuse(403, "a node downloads over loopback (an SSH tunnel) or the tailnet"));
    }
    let token = head
        .get("Authorization")
        .and_then(|auth| {
            auth.get(..7)
                .filter(|scheme| scheme.eq_ignore_ascii_case("bearer "))
                .map(|_| auth[7..].trim())
        })
        .unwrap_or("");
    let Some(admitted) = links.admit(token) else {
        return Err(refuse(401, "no live node token"));
    };
    match crate::mars::node_update::served_file(rest) {
        Some(found) => {
            say(&format!("node {}: downloading {rest}", admitted.node));
            Ok(found)
        }
        None => Err(refuse(404, "the serving release carries no such node binary")),
    }
}

/// `POST /api/node/pair` `{"code": <secret>}`: a one-time code for a node token, from loopback or
/// the tailnet only. The token goes back once, in this answer; only its digest is kept.
async fn node_pair(
    client: &mut TcpStream,
    peer: SocketAddr,
    head: &Head,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    links: &crate::mars::links::Links,
) -> Written {
    let refuse = |code: u16, why: &str| {
        let body = format!("{{\"error\": {}}}", answers::json_string(why));
        answers::send_json(code, &body, false, true)
    };
    if !crate::mars::node::loopback_or_tailnet(peer.ip()) {
        return refuse(403, "a node pairs over loopback (an SSH tunnel) or the tailnet");
    }
    let length = head.content_length_if_framed();
    if length > 4096 || head.has_value("Transfer-Encoding") {
        return refuse(400, "a pairing is a small JSON body");
    }
    let length = length as usize;
    let mut chunk = [0u8; 4096];
    while buffer.len() < length {
        match client.read(&mut chunk).await {
            Ok(0) | Err(_) => return refuse(400, "the pairing's body ended early"),
            Ok(got) => buffer.extend_from_slice(&chunk[..got]),
        }
    }
    let body: Vec<u8> = buffer.drain(..length).collect();
    *still_unread = false;
    let code = serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .and_then(|asked| asked.get("code").and_then(|c| c.as_str()).map(str::to_owned))
        .unwrap_or_default();
    match links.redeem(&code) {
        Ok(paired) => {
            say(&format!("node {}: paired ({}) from {peer}", paired.node, paired.label));
            let body = serde_json::json!({"node": paired.node, "token": paired.token,
                                          "label": paired.label});
            answers::send_json(200, &body.to_string(), false, true)
        }
        Err(why) => {
            say(&format!("node pairing refused from {peer}: {why}"));
            refuse(403, &why)
        }
    }
}

/// The owner's console view of nodes (loopback, the boot secret): `GET /private/nodes` lists them
/// (`?ask=capacity` asks each linked node), `POST /private/node/revoke?node=<id>` ends a node's
/// tokens and its link at once.
async fn node_private(
    method: &str,
    target: &str,
    shared: &Shared,
    links: &crate::mars::links::Links,
) -> Written {
    let query = target.split_once('?').map_or("", |(_, query)| query);
    let param = |name: &str| {
        query.split('&').find_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            (key == name).then(|| value.to_owned())
        })
    };
    let path = target.split('?').next().unwrap_or(target);
    let mars = &shared.mars;
    if method == "GET" && path == "/private/nodes" {
        let mut nodes = Vec::new();
        let mut ids = vec![crate::mars::LOCAL.to_owned()];
        for (id, _) in mars.known() {
            ids.push(id);
        }
        for id in ids {
            let known = mars.known().into_iter().find(|(held, _)| *held == id).map(|(_, k)| k);
            let linked = if id == crate::mars::LOCAL {
                true
            } else {
                mars.remote(&id).is_some()
            };
            let facts = mars.remote(&id).and_then(|link| link.facts());
            // Whether it runs this server's release: a node that does not is offered no work.
            let build_differs = crate::mars::build_differs(&id, facts.as_ref());
            let mut row = serde_json::json!({
                "node": id,
                "linked": linked,
                "known": known,
                "facts": facts,
                "server_commit": crate::mars::build_commit(),
                "build_differs": build_differs,
                "sessions": mars.runs().sessions_on(&id),
            });
            if param("ask").as_deref() == Some("capacity") && (linked && id != crate::mars::LOCAL) {
                row["capacity"] = match mars
                    .ask_node(&id, "_mars/capacity", serde_json::json!({}))
                    .await
                {
                    Ok(answer) => answer,
                    Err(why) => serde_json::json!({"error": why}),
                };
            }
            nodes.push(row);
        }
        let body = serde_json::json!({"nodes": nodes, "paired": links.paired()});
        return answers::send_json(200, &body.to_string(), false, true);
    }
    if method == "POST" && path == "/private/node/revoke" {
        let Some(node) = param("node") else {
            return answers::send_json(400, "{\"error\": \"name the node\"}", false, true);
        };
        return match mars.revoke(&node) {
            Ok(ended) => {
                say(&format!("node {node}: revoked ({ended} token(s)); its link is cut"));
                let body = serde_json::json!({"node": node, "tokens_ended": ended});
                answers::send_json(200, &body.to_string(), false, true)
            }
            Err(why) => {
                let body = format!("{{\"error\": {}}}", answers::json_string(&why));
                answers::send_json(500, &body, false, true)
            }
        };
    }
    answers::no_such_surface(false)
}

/// The refusals of the door a route replaced, in its order.
/// Python's `_refused_origin` (`owner_auth.origin_refusal`): a 403 for a state-changing request
/// whose `Origin` is not this server's. A request whose Host is refused is left to that refusal,
/// which Python makes first and every door here makes too.
fn refused_origin(head: &Head, shared: &Shared, body_unread: bool) -> Option<Written> {
    if !checks::host_allowed(head.get("Host"), &shared.allowed_hosts) {
        return None;
    }
    let why = owner::origin_refusal(
        head,
        shared.owner.is_some(),
        shared.owner_public_origin.as_deref(),
        |host| checks::host_allowed(Some(host), &shared.allowed_hosts),
    )?;
    let body = serde_json::json!({"error": why, "kind": "PermissionError"});
    Some(answers::send_json(403, &body.to_string(), body_unread, true))
}

fn door_refuses(
    door: handlers::Door,
    head: &Head,
    method: &str,
    path: &str,
    body_unread: bool,
    shared: &Shared,
) -> Option<Written> {
    let host = head.get("Host");
    if !checks::host_allowed(host, &shared.allowed_hosts) {
        return Some(answers::refused_host(host, body_unread));
    }
    if door.checks_client()
        && checks::client_missing(
            method,
            path,
            head.get(checks::CLIENT_HEADER),
            head.get(checks::GRANT_HEADER),
        )
    {
        return Some(answers::missing_client(body_unread));
    }
    if head.has_value(checks::GRANT_HEADER)
        && let Some(wording) = door.grant_refusal(method, path)
    {
        let wording = wording.as_str();
        return Some(if door == handlers::Door::Artifact {
            answers::send_artifact(
                403,
                "application/json",
                answers::json_object(&[("error", wording)]).as_bytes(),
                body_unread,
                true,
            )
        } else if matches!(door, handlers::Door::Document | handlers::Door::PresentationPicture) {
            answers::grant_refused_as_artifact(wording, path, body_unread)
        } else {
            answers::grant_refused(wording, path, body_unread)
        });
    }
    None
}

/// Forward to Python. A request framed by `Transfer-Encoding` goes on as a head alone: nothing
/// here decodes it and nor does Python, so its body isn't a body, and the connection ends with
/// this answer so that those bytes can't be read as the next request.
/// The native grant behind a call to `/api/worker`, as it stands now: `None` for any other
/// request, and for a token no live native run holds.
fn handed_over(head: &Head, shared: &Shared) -> Option<String> {
    let Line::Plain { method, target, .. } = &head.line else {
        return None;
    };
    if method != "POST" || target.split('?').next() != Some("/api/worker") {
        return None;
    }
    shared
        .native_grants
        .handover(head.get(checks::GRANT_HEADER)?)
}

/// The hand-started sessions this front holds the grants of, said beside a forwarded call that may
/// ask Python whether one is held (`authority.session_held`): the agent door (a session's leases)
/// and the session route (a renewal). `None` for any other request, and when it holds none.
fn sessions_held(head: &Head, shared: &Shared) -> Option<String> {
    let Line::Plain { method, target, .. } = &head.line else {
        return None;
    };
    let path = target.split('?').next();
    if method != "POST"
        || !matches!(path, Some("/api/worker" | super::session_door::PATH))
    {
        return None;
    }
    shared.native_grants.sessions_said()
}

/// End a compatibility case at a native route whose Python handler is retired. Availability
/// classes deliberately fall through to the ordinary retryable forward path.
async fn terminal_compat(
    client: &mut TcpStream,
    head: &Head,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    python_handler: bool,
    class: Class,
    reason: &str,
) -> Option<Next> {
    if python_handler || class != Class::Compat {
        return None;
    }
    if head.expects_continue() {
        let _ = client.write_all(CONTINUE).await;
    }
    if !head.has_value("Transfer-Encoding") {
        discard(client, buffer, head, still_unread).await;
    }
    Some(give(client, answers::unsupported_shape(reason)).await)
}

async fn send_on(
    client: &mut TcpStream,
    peer: SocketAddr,
    head: &Head,
    buffer: &mut Vec<u8>,
    shared: &Shared,
    client_closes: bool,
    still_unread: &mut bool,
) -> Next {
    // A NATIVE RUN'S CALL THAT PYTHON ANSWERS carries the grant this front admitted it by, which
    // Python holds nowhere (`front/forward.rs`).
    let handed = handed_over(head, shared);
    let sessions = sessions_held(head, shared);
    let request = forward::for_python_handing(
        head,
        &peer.ip().to_canonical().to_string(),
        &shared.secret,
        forward::Handed {
            grant: handed.as_deref(),
            sessions: sessions.as_deref(),
        },
    );
    let framed_by_length =
        matches!(head.line, Line::Plain { .. }) && !head.has_value("Transfer-Encoding");
    let declared = if framed_by_length {
        head.content_length_if_framed()
    } else {
        0
    };
    let in_hand = usize::try_from(declared)
        .unwrap_or(usize::MAX)
        .min(buffer.len());
    let mut remaining = declared - in_hand as u64;
    let body = Body {
        already: &buffer[..in_hand],
        remaining: &mut remaining,
    };
    let result = forward::forward(
        client,
        shared.upstream,
        &request,
        head,
        body,
        client_closes || !framed_by_length,
    )
    .await;
    buffer.drain(..in_hand);
    if framed_by_length {
        *still_unread = remaining > 0;
    }
    match result {
        Ok(Forwarded::KeepOpen) => Next::Another,
        Ok(Forwarded::Close) => Next::End,
        Err(answer) => give(client, answer).await,
    }
}

/// A read a route of the front's own didn't answer, to Python: shared with the same read already
/// on its way there, and waiting for a place among [`super::flights::MOST_FORWARDED_READS`]
/// (`front/flights.rs`). A read that can't be shared goes on as any forward does. Returns what
/// the connection does next and how it went, for its time's name.
#[allow(clippy::too_many_arguments)]
async fn send_on_shared(
    client: &mut TcpStream,
    peer: SocketAddr,
    head: &Head,
    target: &str,
    buffer: &mut Vec<u8>,
    shared: &Shared,
    client_closes: bool,
    still_unread: &mut bool,
) -> (Next, &'static str) {
    let peer_ip = peer.ip().to_canonical().to_string();
    let Some(key) = flights::key(head, target, &peer_ip) else {
        let next = send_on(
            client,
            peer,
            head,
            buffer,
            shared,
            client_closes,
            still_unread,
        )
        .await;
        return (next, "forwarded");
    };
    let request = forward::for_python(head, &peer_ip, &shared.secret);
    let lane = Lane::of(head, target.split('?').next().unwrap_or(target));
    match shared.flights.read_in(lane, key, request, client).await {
        None => (Next::End, "forwarded:client gone"),
        Some(Got::Yours(python, got)) => {
            let next = match forward::relay_handed(client, python, got, client_closes).await {
                Ok(Forwarded::KeepOpen) => Next::Another,
                Ok(Forwarded::Close) => Next::End,
                Err(answer) => give(client, answer).await,
            };
            (next, "forwarded")
        }
        Some(Got::Shared(Landed::Answer { bytes, says_close })) => {
            let next = if client.write_all(&bytes).await.is_err() || says_close || client_closes {
                Next::End
            } else {
                Next::Another
            };
            (next, "forwarded")
        }
        Some(Got::Shared(Landed::Busy)) => (
            give(client, answers::busy(flights::RETRY_AFTER_S)).await,
            lane.busy_label(),
        ),
        Some(Got::Shared(Landed::Gone(why))) => {
            (give(client, answers::python_gone(why)).await, "forwarded")
        }
        Some(Got::Shared(Landed::NotShared)) => {
            let next = send_on(
                client,
                peer,
                head,
                buffer,
                shared,
                client_closes,
                still_unread,
            )
            .await;
            (next, "forwarded")
        }
    }
}

pub(super) async fn discard(
    client: &mut TcpStream,
    buffer: &mut Vec<u8>,
    head: &Head,
    still_unread: &mut bool,
) {
    let declared = head.content_length_if_framed();
    let in_hand = usize::try_from(declared)
        .unwrap_or(usize::MAX)
        .min(buffer.len());
    buffer.drain(..in_hand);
    let all_read = forward::discard_small_body(client, in_hand as u64, declared).await;
    if all_read && !head.has_value("Transfer-Encoding") {
        *still_unread = false;
    }
}

async fn give(client: &mut TcpStream, answer: Written) -> Next {
    if client.write_all(&answer.bytes).await.is_err() || answer.closes {
        Next::End
    } else {
        Next::Another
    }
}

/// A file's bytes as `application/octet-stream`, `length` long.
async fn stream_file(
    client: &mut TcpStream,
    path: &std::path::Path,
    length: u64,
    closes: bool,
) -> Next {
    use tokio::io::AsyncReadExt;

    if client.write_all(&answers::binary_head(length)).await.is_err() {
        return Next::End;
    }
    let Ok(mut file) = tokio::fs::File::open(path).await else {
        return Next::End;
    };
    let mut buf = vec![0_u8; 64 * 1024];
    let mut sent = 0_u64;
    loop {
        let Ok(n) = file.read(&mut buf).await else { return Next::End };
        if n == 0 {
            return if closes || sent != length { Next::End } else { Next::Another };
        }
        sent += n as u64;
        if client.write_all(&buf[..n]).await.is_err() {
            return Next::End;
        }
    }
}

async fn stream_download(
    client: &mut TcpStream,
    path: &std::path::Path,
    length: u64,
    filename: &str,
    closes: bool,
) -> Next {
    use tokio::io::AsyncReadExt;

    if client.write_all(&answers::download_head(length, filename)).await.is_err() {
        return Next::End;
    }
    let Ok(mut file) = tokio::fs::File::open(path).await else {
        return Next::End;
    };
    let mut buf = vec![0_u8; 64 * 1024];
    loop {
        let Ok(n) = file.read(&mut buf).await else { return Next::End };
        if n == 0 {
            return if closes { Next::End } else { Next::Another };
        }
        if client.write_all(&buf[..n]).await.is_err() {
            return Next::End;
        }
    }
}

#[cfg(test)]
mod watching {
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    use super::*;

    async fn pair() -> (TcpStream, TcpStream) {
        let listening = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listening.local_addr().unwrap();
        let (accepted, there) = tokio::join!(listening.accept(), TcpStream::connect(at));
        (accepted.unwrap().0, there.unwrap())
    }

    #[tokio::test]
    async fn a_download_is_streamed_before_its_whole_file_can_fit_in_the_socket() {
        let path = std::env::temp_dir().join(format!(
            "mentis-stream-check-{}.zip",
            std::process::id()
        ));
        let bytes = vec![0x5a; 16 * 1024 * 1024];
        std::fs::write(&path, &bytes).unwrap();
        let (mut server, mut client) = pair().await;
        let sent_path = path.clone();
        let sending = tokio::spawn(async move {
            stream_download(&mut server, &sent_path, bytes.len() as u64, "x.zip", true).await
        });
        let mut first = vec![0; 128 * 1024];
        let n = client.read(&mut first).await.unwrap();
        assert!(first[..n].starts_with(b"HTTP/1.1 200 OK\r\n"));
        assert!(!sending.is_finished(), "the whole 16 MiB was buffered instead of streamed");
        let mut rest = Vec::new();
        client.read_to_end(&mut rest).await.unwrap();
        assert!(matches!(sending.await.unwrap(), Next::End));
        std::fs::remove_file(path).unwrap();
    }

    /// Runs until told, and says so: as a handler looking at `Ask::gone`.
    fn handler(gone: Arc<AtomicBool>) -> tokio::task::JoinHandle<bool> {
        tokio::task::spawn_blocking(move || {
            let until = Instant::now() + Duration::from_secs(10);
            while Instant::now() < until {
                if gone.load(Ordering::Relaxed) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            false
        })
    }

    #[tokio::test]
    async fn a_client_leaving_tells_the_handler() {
        let (here, there) = pair().await;
        let gone = Arc::new(AtomicBool::new(false));
        let task = handler(gone.clone());
        drop(there);
        assert!(until_it_leaves(&here, task, &gone).await.unwrap());
    }

    #[tokio::test]
    async fn a_client_still_there_is_not_taken_for_gone_and_its_bytes_stay() {
        let (here, mut there) = pair().await;
        let gone = Arc::new(AtomicBool::new(false));
        there.write_all(b"GET").await.unwrap();
        let task = tokio::task::spawn_blocking(|| 7);
        assert_eq!(until_it_leaves(&here, task, &gone).await.unwrap(), 7);
        assert!(!gone.load(Ordering::Relaxed));
        let mut seen = [0; 3];
        here.peek(&mut seen).await.unwrap();
        assert_eq!(&seen, b"GET");
    }
}

#[cfg(test)]
mod node_port_tests {
    use super::node_route;

    #[test]
    fn the_node_port_answers_the_node_routes_and_the_agent_door_only() {
        assert!(node_route("POST", "/api/node/link"));
        assert!(node_route("POST", "/api/node/pair"));
        assert!(node_route("GET", "/api/node/binaries/linux-x86_64/mars"));
        assert!(node_route("POST", "/api/worker"));
        for (method, path) in [("GET", "/"), ("GET", "/api/server"), ("POST", "/fluid/api/posts"),
                               ("POST", "/private/stop"), ("GET", "/api/worker"),
                               ("POST", "/api/worker/session"), ("POST", "/api/owner/login")] {
            assert!(!node_route(method, path), "{method} {path}");
        }
    }
}
