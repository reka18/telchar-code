//! Every route of `telchar/remote/1`, told from a request's method and
//! path alone, and what each costs the device under its rate limit
//! (D124). The router ([`super::routes::route_with`]) dispatches on
//! [`Route`], and [`Route::cost`] is one exhaustive match over it: a route
//! added to the router doesn't compile until it's classified here.

/// A rate-limited kind of request (D124), each a token bucket per device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Class {
    /// Reads: every `GET` and `HEAD`, `PUT …/read`, and throwing away a
    /// photo not sent yet (no audit row).
    Read,
    /// Acts that write audit rows.
    Action,
    /// Starting a background session.
    Start,
}

impl Class {
    /// As the 429's `class` and the log say it.
    pub fn name(self) -> &'static str {
        match self {
            Class::Read => "read",
            Class::Action => "action",
            Class::Start => "start",
        }
    }
}

/// What a request costs its device (D124).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cost {
    /// One `read` token; one of the requests in flight.
    Read,
    /// A read that writes an audit row (a file opened, artifacts listed or
    /// shown): one `read` token and one `action` token, so it can't write
    /// rows faster than an action can.
    AuditedRead,
    /// One `action` token.
    Action,
    /// One `start` token.
    Start,
    /// An event stream: one `read` token, and one of the streams open at
    /// once (not of the requests in flight).
    Stream,
    /// A shared file's piece (`PUT uploads/{uid}`): its cost depends on
    /// the share (#393), so the gateway resolves it before admitting it,
    /// from memory: [`Cost::Free`] for a piece of one of this device's own
    /// shares (in progress, finished, or failed lately), which the share
    /// quota and the offset rule already bound; [`Cost::Read`] for any
    /// other, which nothing else bounds. Unresolved, it costs a read.
    Piece,
    /// No token: a piece of the device's own share ([`Cost::Piece`]).
    /// Still one of the requests in flight.
    Free,
}

impl Cost {
    /// The buckets it takes a token from, in the order they're checked.
    pub fn classes(self) -> &'static [Class] {
        match self {
            Cost::Read | Cost::Stream | Cost::Piece => &[Class::Read],
            Cost::AuditedRead => &[Class::Read, Class::Action],
            Cost::Action => &[Class::Action],
            Cost::Start => &[Class::Start],
            Cost::Free => &[],
        }
    }

    /// Whether it's an event stream, counted among the streams open at
    /// once rather than the requests in flight.
    pub fn stream(self) -> bool {
        self == Cost::Stream
    }
}

/// A route of `telchar/remote/1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route<'a> {
    /// `GET /v1/machine`.
    Machine,
    /// `GET /v1/hosting/folders`.
    HostingFolders,
    /// `POST /v1/sessions`: start a background session (D92).
    StartSession,
    /// `GET /v1/sessions`.
    Sessions,
    /// `GET /v1/events`.
    AllEvents,
    /// `/v1/sessions/{id}/…`.
    Session(&'a str, In<'a>),
}

/// A route under `/v1/sessions/{id}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum In<'a> {
    /// `GET` (the snapshot).
    Snapshot,
    /// `GET messages`.
    Messages,
    /// `GET media/{ref…}`.
    Media(&'a [&'a str]),
    /// `GET tools/{call}/output`.
    ToolOutput(&'a str),
    /// `GET events`.
    Events,
    /// `GET config`.
    Config,
    /// `GET commands`.
    Commands,
    /// `GET diff`.
    Diff,
    /// `GET jobs`.
    Jobs,
    /// `GET jobs/{jid}/output`.
    JobOutput(&'a str),
    /// `GET agents`.
    Agents,
    /// `GET` or `HEAD files/open`.
    FileOpen,
    /// `GET artifacts`.
    Artifacts,
    /// `GET artifacts/{aid}`.
    Artifact(&'a str),
    /// `GET` or `HEAD artifacts/{aid}/content`.
    ArtifactContent(&'a str),
    /// `POST artifacts/{aid}/save`.
    ArtifactSave(&'a str),
    /// `PUT read`.
    MarkRead,
    /// `POST attachments`: a photo's upload.
    Attach,
    /// `DELETE attachments/{aid}`.
    DeleteAttachment(&'a str),
    /// `POST uploads`: a shared file's start.
    ShareBegin,
    /// `GET uploads/{uid}`.
    ShareStatus(&'a str),
    /// `PUT uploads/{uid}`: a piece of a shared file.
    SharePiece(&'a str),
    /// `DELETE uploads/{uid}`.
    ShareDelete(&'a str),
    /// `POST open`: reopen a closed session.
    Open,
    /// `POST stop`: stop a background session.
    Stop,
    /// A control request, given to [`super::routes`]' `control_request`
    /// as it is: `POST messages`, `abort`, `undo`, `redo`, `background`,
    /// `jobs/{jid}/cancel`, `agents/{aid}/stop`, `permissions/{pid}`,
    /// `questions/{qid}`, and `PUT config`.
    Control(&'a [&'a str]),
}

impl<'a> Route<'a> {
    /// The route `method` asks for at `parts` (the path, without its query
    /// or a trailing `/`, split at `/`); `None` when there's none.
    pub fn parse(method: &str, parts: &'a [&'a str]) -> Option<Route<'a>> {
        let get = method == "GET";
        Some(match parts {
            ["", "v1", "machine"] if get => Route::Machine,
            ["", "v1", "hosting", "folders"] if get => Route::HostingFolders,
            ["", "v1", "sessions"] if method == "POST" => Route::StartSession,
            ["", "v1", "sessions"] if get => Route::Sessions,
            ["", "v1", "events"] if get => Route::AllEvents,
            ["", "v1", "sessions", id, rest @ ..] => Route::Session(id, In::parse(method, rest)?),
            _ => return None,
        })
    }

    /// What it costs the device (D124): the one table of the rate limit.
    pub fn cost(&self) -> Cost {
        match self {
            Route::Machine | Route::HostingFolders | Route::Sessions => Cost::Read,
            Route::AllEvents => Cost::Stream,
            Route::StartSession => Cost::Start,
            Route::Session(_, at) => match at {
                In::Snapshot
                | In::Messages
                | In::Media(_)
                | In::ToolOutput(_)
                | In::Config
                | In::Commands
                | In::Diff
                | In::Jobs
                | In::JobOutput(_)
                | In::Agents
                | In::Artifact(_)
                | In::ShareStatus(_)
                | In::MarkRead
                // A photo not sent yet thrown away: no audit row.
                | In::DeleteAttachment(_) => Cost::Read,
                In::Events => Cost::Stream,
                In::FileOpen | In::Artifacts | In::ArtifactContent(_) => Cost::AuditedRead,
                In::ArtifactSave(_)
                | In::Attach
                | In::ShareBegin
                | In::ShareDelete(_)
                | In::Open
                | In::Stop
                | In::Control(_) => Cost::Action,
                // Free for the device's own share, else a read (#393).
                In::SharePiece(_) => Cost::Piece,
            },
        }
    }
}

impl<'a> In<'a> {
    fn parse(method: &str, rest: &'a [&'a str]) -> Option<In<'a>> {
        Some(match (method, rest) {
            ("GET" | "HEAD", ["files", "open"]) => In::FileOpen,
            ("GET" | "HEAD", ["artifacts", aid, "content"]) => In::ArtifactContent(aid),
            ("GET", ["artifacts"]) => In::Artifacts,
            ("GET", ["artifacts", aid]) => In::Artifact(aid),
            ("POST", ["artifacts", aid, "save"]) => In::ArtifactSave(aid),
            ("GET", []) => In::Snapshot,
            ("GET", ["messages"]) => In::Messages,
            ("GET", ["media", r @ ..]) => In::Media(r),
            ("GET", ["tools", call, "output"]) => In::ToolOutput(call),
            ("GET", ["events"]) => In::Events,
            ("GET", ["config"]) => In::Config,
            ("GET", ["commands"]) => In::Commands,
            ("PUT", ["read"]) => In::MarkRead,
            ("GET", ["diff"]) => In::Diff,
            ("GET", ["jobs"]) => In::Jobs,
            ("GET", ["agents"]) => In::Agents,
            ("GET", ["jobs", jid, "output"]) => In::JobOutput(jid),
            ("POST", ["attachments"]) => In::Attach,
            ("DELETE", ["attachments", aid]) => In::DeleteAttachment(aid),
            ("POST", ["uploads"]) => In::ShareBegin,
            ("GET", ["uploads", uid]) => In::ShareStatus(uid),
            ("PUT", ["uploads", uid]) => In::SharePiece(uid),
            ("DELETE", ["uploads", uid]) => In::ShareDelete(uid),
            ("POST", ["open"]) => In::Open,
            ("POST", ["stop"]) => In::Stop,
            ("POST", ["messages" | "abort" | "undo" | "redo" | "background"])
            | ("POST", ["jobs", _, "cancel"])
            | ("POST", ["agents", _, "stop"])
            | ("POST", ["permissions", _])
            | ("POST", ["questions", _])
            | ("PUT", ["config"]) => In::Control(rest),
            _ => return None,
        })
    }
}

/// What a request for `path` with `method` costs (D124), from its head
/// alone. A request for no route costs a read, as it does the work of one
/// (the device's row is read) and writes nothing. A shared file's piece is
/// resolved with `owns`, told its session and upload id: whether it's a
/// piece of the device's own share (#393).
pub fn cost_of(method: &str, path: &str, owns: impl FnOnce(&str, &str) -> bool) -> Cost {
    let parts: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    match Route::parse(method, &parts) {
        None => Cost::Read,
        Some(Route::Session(session, In::SharePiece(uid))) => {
            if owns(session, uid) {
                Cost::Free
            } else {
                Cost::Read
            }
        }
        Some(r) => r.cost(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_route_has_its_class() {
        let cases: &[(&str, &str, Cost)] = &[
            ("GET", "/v1/machine", Cost::Read),
            ("GET", "/v1/hosting/folders", Cost::Read),
            ("GET", "/v1/sessions", Cost::Read),
            ("GET", "/v1/sessions/", Cost::Read),
            ("POST", "/v1/sessions", Cost::Start),
            ("GET", "/v1/events", Cost::Stream),
            ("GET", "/v1/sessions/ses_1", Cost::Read),
            ("GET", "/v1/sessions/ses_1/messages", Cost::Read),
            ("GET", "/v1/sessions/ses_1/media/r1", Cost::Read),
            ("GET", "/v1/sessions/ses_1/tools/c1/output", Cost::Read),
            ("GET", "/v1/sessions/ses_1/events", Cost::Stream),
            ("GET", "/v1/sessions/ses_1/config", Cost::Read),
            ("GET", "/v1/sessions/ses_1/commands", Cost::Read),
            ("GET", "/v1/sessions/ses_1/diff", Cost::Read),
            ("GET", "/v1/sessions/ses_1/jobs", Cost::Read),
            ("GET", "/v1/sessions/ses_1/jobs/j1/output", Cost::Read),
            ("GET", "/v1/sessions/ses_1/agents", Cost::Read),
            ("GET", "/v1/sessions/ses_1/artifacts/a1", Cost::Read),
            ("GET", "/v1/sessions/ses_1/uploads/u1", Cost::Read),
            ("PUT", "/v1/sessions/ses_1/read", Cost::Read),
            ("GET", "/v1/sessions/ses_1/files/open", Cost::AuditedRead),
            ("HEAD", "/v1/sessions/ses_1/files/open", Cost::AuditedRead),
            ("GET", "/v1/sessions/ses_1/artifacts", Cost::AuditedRead),
            (
                "GET",
                "/v1/sessions/ses_1/artifacts/a1/content",
                Cost::AuditedRead,
            ),
            (
                "HEAD",
                "/v1/sessions/ses_1/artifacts/a1/content",
                Cost::AuditedRead,
            ),
            ("POST", "/v1/sessions/ses_1/artifacts/a1/save", Cost::Action),
            ("POST", "/v1/sessions/ses_1/attachments", Cost::Action),
            ("DELETE", "/v1/sessions/ses_1/attachments/p1", Cost::Read),
            ("POST", "/v1/sessions/ses_1/uploads", Cost::Action),
            ("DELETE", "/v1/sessions/ses_1/uploads/u1", Cost::Action),
            ("PUT", "/v1/sessions/ses_1/uploads/u1", Cost::Piece),
            ("POST", "/v1/sessions/ses_1/open", Cost::Action),
            ("POST", "/v1/sessions/ses_1/stop", Cost::Action),
            ("POST", "/v1/sessions/ses_1/messages", Cost::Action),
            ("POST", "/v1/sessions/ses_1/abort", Cost::Action),
            ("POST", "/v1/sessions/ses_1/undo", Cost::Action),
            ("POST", "/v1/sessions/ses_1/redo", Cost::Action),
            ("POST", "/v1/sessions/ses_1/background", Cost::Action),
            ("POST", "/v1/sessions/ses_1/jobs/j1/cancel", Cost::Action),
            ("POST", "/v1/sessions/ses_1/agents/a1/stop", Cost::Action),
            ("POST", "/v1/sessions/ses_1/permissions/p1", Cost::Action),
            ("POST", "/v1/sessions/ses_1/questions/q1", Cost::Action),
            ("PUT", "/v1/sessions/ses_1/config", Cost::Action),
        ];
        for (method, path, cost) in cases {
            let parts: Vec<&str> = path.trim_end_matches('/').split('/').collect();
            assert!(
                Route::parse(method, &parts).is_some(),
                "{method} {path} is a route"
            );
            let parts: Vec<&str> = path.trim_end_matches('/').split('/').collect();
            let r = Route::parse(method, &parts).unwrap();
            assert_eq!(r.cost(), *cost, "{method} {path}");
        }
    }

    // #393: a piece is free only for the device's own share, told the
    // session and upload id from the path; any other costs a read.
    #[test]
    fn a_piece_is_free_only_for_the_devices_own_share() {
        let path = "/v1/sessions/ses_1/uploads/u1";
        let mut asked = None;
        let cost = cost_of("PUT", path, |s, u| {
            asked = Some((s.to_string(), u.to_string()));
            true
        });
        assert_eq!(cost, Cost::Free);
        assert_eq!(asked, Some(("ses_1".to_string(), "u1".to_string())));
        assert_eq!(cost_of("PUT", path, |_, _| false), Cost::Read);
        // Nothing else asks.
        assert_eq!(
            cost_of("GET", "/v1/sessions/ses_1/uploads/u1", |_, _| panic!(
                "asked"
            )),
            Cost::Read
        );
    }

    #[test]
    fn what_no_route_is_costs_a_read() {
        for (method, path) in [
            ("GET", "/v1/nothing"),
            ("HEAD", "/v1/machine"),
            ("DELETE", "/v1/sessions"),
            ("POST", "/v1/sessions/ses_1/nothing"),
            ("PATCH", "/v1/sessions/ses_1/messages"),
            ("GET", "/v1/sessions/ses_1/abort"),
            ("POST", "/v1/sessions/ses_1/jobs/j1/output"),
        ] {
            let parts: Vec<&str> = path.trim_end_matches('/').split('/').collect();
            assert_eq!(Route::parse(method, &parts), None, "{method} {path}");
            assert_eq!(
                cost_of(method, path, |_, _| true),
                Cost::Read,
                "{method} {path}"
            );
        }
    }

    #[test]
    fn only_the_shared_file_piece_is_free_and_only_event_streams_are_streams() {
        assert_eq!(Cost::Free.classes(), &[] as &[Class]);
        // Unresolved, a piece costs a read (#393).
        assert_eq!(Cost::Piece.classes(), &[Class::Read]);
        assert_eq!(Cost::AuditedRead.classes(), &[Class::Read, Class::Action]);
        assert!(Cost::Stream.stream());
        assert!(!Cost::Read.stream() && !Cost::Free.stream());
    }
}
