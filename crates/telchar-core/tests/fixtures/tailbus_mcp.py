"""A fake `tailbus mcp` for tests (D91): tailbus's tools, with every call
and the environment it started with logged as JSON lines to
$FAKE_TAILBUS_LOG. msg_wait and msg_recv hand out the messages in
$FAKE_TAILBUS_INBOX (a JSON list) once, as structuredContent beside the
text, then none (an empty msg_wait waits 0.2 s); with $FAKE_TAILBUS_TEXT_ONLY set they send text only, as
an older tailbus does.

An ask_send answers "Ask id: 01ASK<n>". Then, by $FAKE_TAILBUS_ON_ASK:
a JSON answer is delivered as an "answer" message on the next msg_wait,
from the sender of the request the ask is about when the fake handed
that request out (else helper@m), or from $FAKE_TAILBUS_ANSWER_FROM;
"cancel" delivers a cancel of the request the ask was about instead,
from that request's sender;
unset, nothing comes back.

$FAKE_TAILBUS_LATER (a JSON list) is handed out on a wait at least two
seconds after the inbox was, then deleted: written again (whole, then
renamed into place), it's handed out again.

A tool named in $FAKE_TAILBUS_FAIL (comma-separated) fails: its call is
logged, and answered with isError.

A msg_send with no reply_to (a new request) answers as tailbus does,
"Sent 01SENT<n> to NAME: stored. It's a request, …"; any other call
answers "ok NAME".

With $FAKE_TAILBUS_HOP set, msg_send's input schema lists a `hop`
argument, as a tailbus that carries a chain's hop count would (D125).

While the file $FAKE_TAILBUS_PAUSE_FILE exists, msg_wait and msg_recv
hand out nothing and say delivery is paused, as tailbus does when its
handoff limit holds an agent (#505): the text its `paused` field holds
too. Messages wait until the file is gone.

While the file $FAKE_TAILBUS_DOWN_FILE exists, msg_wait and msg_recv
fail as tailbus's do while its daemon is away (#511): isError, text
only, nothing handed out.

When $FAKE_TAILBUS_OLD_FILE exists as the fake starts, it's an older
tailbus for its whole life, as with $FAKE_TAILBUS_TEXT_ONLY: msg_wait and
msg_recv list no outputSchema and hand messages out as text only, once.
An update shows only in a fake started after the file is gone, as an
updated tailbus does only in a new `tailbus mcp`.

Once the file $FAKE_TAILBUS_REFUSE_FILE has been seen by a call, the
fake's hold on its name was refused, as when another live session holds
it: every call fails, for the rest of its life, as tailbus's does (its
hold loop gives up). A fake started after the file is gone holds it.

While $FAKE_TAILBUS_EXIT_FILE exists, a fake that starts exits at once,
as a server that can't be started.

msg_ack answers "ok msg_ack", as any other call does; the test reads the
log for it.

A tool named in $FAKE_TAILBUS_STALL (comma-separated) is logged, then
answered only after 30 seconds, as a stalled tailbus would; nothing else
is answered meanwhile, and it exits if the program that started it does.
With $FAKE_TAILBUS_STALL_ALONE set, other calls are answered meanwhile,
as tailbus's own server, which serves each call on a thread, does.

With $FAKE_TAILBUS_NEED_DAEMON set, it looks for the daemon as tailbus
does (#426): `bus.sock` in $TAILBUS_HOME (or $ACRBUS_HOME), else
$XDG_STATE_HOME/tailbus, else ~/.local/state/tailbus, by its own
environment. With none there, every call fails as tailbus's does when its
daemon isn't running."""
import json, os, sys, threading, time

LOG = os.environ.get("FAKE_TAILBUS_LOG")
INBOX = os.environ.get("FAKE_TAILBUS_INBOX")
TEXT_ONLY = bool(os.environ.get("FAKE_TAILBUS_TEXT_ONLY"))
ON_ASK = os.environ.get("FAKE_TAILBUS_ON_ASK")
# Seconds an ask_send takes, to let a test cancel while one is going out.
ASK_DELAY = float(os.environ.get("FAKE_TAILBUS_ASK_DELAY", "0"))
LATER = os.environ.get("FAKE_TAILBUS_LATER")
FAIL = set(filter(None, os.environ.get("FAKE_TAILBUS_FAIL", "").split(",")))
STALL = set(filter(None, os.environ.get("FAKE_TAILBUS_STALL", "").split(",")))
STALL_ALONE = bool(os.environ.get("FAKE_TAILBUS_STALL_ALONE"))
OUT = threading.Lock()
HOP = bool(os.environ.get("FAKE_TAILBUS_HOP"))
ANSWER_FROM = os.environ.get("FAKE_TAILBUS_ANSWER_FROM")
NEED_DAEMON = bool(os.environ.get("FAKE_TAILBUS_NEED_DAEMON"))
PAUSE_FILE = os.environ.get("FAKE_TAILBUS_PAUSE_FILE")
DOWN_FILE = os.environ.get("FAKE_TAILBUS_DOWN_FILE")
OLD_FILE = os.environ.get("FAKE_TAILBUS_OLD_FILE")
if OLD_FILE and os.path.exists(OLD_FILE):
    TEXT_ONLY = True
REFUSE_FILE = os.environ.get("FAKE_TAILBUS_REFUSE_FILE")
# A server that can't start: gone at once while this file exists.
EXIT_FILE = os.environ.get("FAKE_TAILBUS_EXIT_FILE")
if EXIT_FILE and os.path.exists(EXIT_FILE):
    sys.exit(1)
refused = False
REFUSED = ("another live session already holds agent api (telchar, process 1). "
           "Set ACRBUS_AGENT to give this session a name of its own.")
# tailbus's own words for a paused agent (bus.rs `paused`, 1.1.0).
PAUSED = ("tailbus has paused your messages. Other agents' messages have reached you 6 times "
          "in a row without your user typing in this session, so new ones wait until your user "
          "does. Don't wait for replies now: finish what you're doing and tell your user where "
          "things stand.")

def tailbus_home():
    for k in ("TAILBUS_HOME", "ACRBUS_HOME"):
        v = os.environ.get(k)
        if v and os.path.isabs(v):
            return v
    x = os.environ.get("XDG_STATE_HOME")
    if x and os.path.isabs(x):
        return os.path.join(x, "tailbus")
    return os.path.join(os.path.expanduser("~"), ".local", "state", "tailbus")

SOCK = os.path.join(tailbus_home(), "bus.sock")
# Who sent each message handed out, by id: an ask's answer comes from
# its request's sender.
senders = {}
taken_at = None
later_taken = False
queued = []
asks = 0
sent = 0

def log(entry):
    if LOG:
        with open(LOG, "a") as f:
            f.write(json.dumps(entry) + "\n")

def send(m):
    with OUT:
        sys.stdout.write(json.dumps(m) + "\n"); sys.stdout.flush()

def answer_later(mid, name):
    """Answer call `mid` after 30 seconds, unless the program that
    started the fake has gone (then the fake goes too)."""
    parent = os.getppid()
    for _ in range(300):
        if os.getppid() != parent:
            os._exit(0)
        time.sleep(0.1)
    send({"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": "ok " + name}]}})

log({"started": {k: os.environ.get(k) for k in ("TAILBUS_AGENT", "TAILBUS_BILLING", "TAILBUS_MODEL")}, "argv": sys.argv[1:],
     "home": {k: os.environ.get(k) for k in ("TAILBUS_HOME", "HOME")}})

TOOLS = ["msg_send", "peer_list", "msg_inbox", "msg_thread", "msg_ack", "msg_cancel",
         "msg_recv", "msg_wait", "model_set", "ask_send", "ask_answer"]
taken = False

def take():
    out = take_all()
    for m in out:
        if m.get("id") and m.get("from"):
            senders[m["id"]] = m["from"]
    return out

def take_all():
    global taken, queued, taken_at, later_taken
    out, queued = queued, []
    if taken and LATER and time.time() - taken_at >= 2 and os.path.exists(LATER):
        later_taken = True
        with open(LATER) as f:
            batch = json.load(f)
        os.remove(LATER)
        return batch + out
    if taken or not INBOX or not os.path.exists(INBOX):
        return out
    taken = True
    taken_at = time.time()
    with open(INBOX) as f:
        return json.load(f) + out

for line in sys.stdin:
    m = json.loads(line)
    method, mid = m.get("method"), m.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": m["params"]["protocolVersion"], "capabilities": {"tools": {}}, "serverInfo": {"name": "tailbus", "version": "0"}, "instructions": "You are on tailbus."}})
        log({"client": m["params"].get("clientInfo")})
    elif method == "tools/list":
        def schema(t):
            if HOP and t == "msg_send":
                return {"type": "object", "properties": {"hop": {"type": "integer"}}}
            return {"type": "object"}
        def tool(t):
            out = {"name": t, "description": t, "inputSchema": schema(t)}
            # tailbus declares these with structured results (0.3.0).
            if t in ("msg_wait", "msg_recv") and not TEXT_ONLY:
                out["outputSchema"] = {"type": "object", "required": ["messages"]}
            return out
        send({"jsonrpc": "2.0", "id": mid, "result": {"tools": [tool(t) for t in TOOLS]}})
    elif method == "tools/call":
        name, args = m["params"]["name"], m["params"].get("arguments", {})
        log({"call": name, "args": args})
        if name in STALL and STALL_ALONE:
            threading.Thread(target=answer_later, args=(mid, name), daemon=True).start()
            continue
        if name in STALL:
            # Gone with the program that started it, not left behind.
            parent = os.getppid()
            for _ in range(300):
                if os.getppid() != parent:
                    sys.exit(0)
                time.sleep(0.1)
        if REFUSE_FILE and os.path.exists(REFUSE_FILE):
            refused = True
        if refused:
            send({"jsonrpc": "2.0", "id": mid, "result": {"isError": True, "content": [{"type": "text", "text": REFUSED}]}})
        elif NEED_DAEMON and not os.path.exists(SOCK):
            text = "the tailbus daemon isn't running (No such file or directory (os error 2) at %s). Start it with `tailbus service install`, or run `tailbus daemon`." % SOCK
            send({"jsonrpc": "2.0", "id": mid, "result": {"isError": True, "content": [{"type": "text", "text": text}]}})
        elif name in FAIL:
            send({"jsonrpc": "2.0", "id": mid, "result": {"isError": True, "content": [{"type": "text", "text": "failed " + name}]}})
        elif name in ("msg_wait", "msg_recv") and DOWN_FILE and os.path.exists(DOWN_FILE):
            text = "the tailbus daemon isn't running (Connection refused (os error 61)). Start it with `tailbus service install`, or run `tailbus daemon`."
            send({"jsonrpc": "2.0", "id": mid, "result": {"isError": True, "content": [{"type": "text", "text": text}]}})
        elif name in ("msg_wait", "msg_recv") and PAUSE_FILE and os.path.exists(PAUSE_FILE):
            result = {"content": [{"type": "text", "text": PAUSED}]}
            if not TEXT_ONLY:
                result["structuredContent"] = {"messages": [], "paused": PAUSED}
            send({"jsonrpc": "2.0", "id": mid, "result": result})
        elif name in ("msg_wait", "msg_recv"):
            msgs = take()
            if not msgs and name == "msg_wait":
                # The real one blocks; a short wait keeps the loop calm.
                time.sleep(0.2)
            text = "tailbus: %d messages" % len(msgs) if msgs else "No new messages."
            result = {"content": [{"type": "text", "text": text}]}
            if not TEXT_ONLY:
                result["structuredContent"] = {"messages": msgs, "paused": None}
            send({"jsonrpc": "2.0", "id": mid, "result": result})
        elif name == "ask_send":
            time.sleep(ASK_DELAY)
            asks += 1
            ask_id = "01ASK%d" % asks
            if ON_ASK == "cancel":
                queued.append({"id": "01CANCEL%d" % asks, "kind": "cancel", "from": senders.get(args.get("reply_to"), "helper@m"), "to": "api@m",
                               "body": "", "reply_to": args.get("reply_to"), "expects_reply": False,
                               "ext": {"cancel": args.get("reply_to")}, "owner": None})
            elif ON_ASK:
                who = ANSWER_FROM or senders.get(args.get("reply_to"), "helper@m")
                queued.append({"id": "01ANS%d" % asks, "kind": "answer", "from": who, "to": "api@m",
                               "body": "", "reply_to": ask_id, "expects_reply": False,
                               "ext": {"answer": json.loads(ON_ASK)}, "owner": None})
            send({"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": "Sent to helper@m: stored. Ask id: %s. The answer comes back as a message of kind \"answer\"." % ask_id}]}})
        elif name == "msg_send" and not args.get("reply_to") and not args.get("progress"):
            # A new request: tailbus's own words, with an id (#397).
            sent += 1
            text = "Sent 01SENT%d to %s: stored. It's a request, so they'll answer it." % (sent, args.get("to"))
            send({"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": text}]}})
        else:
            send({"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": "ok " + name}]}})
    elif mid is not None:
        send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32601, "message": "unknown"}})
