//! Light loading (D61): a snapshot or a page of messages with each image,
//! PDF or other file named and described instead of carried
//! (`?media=meta`), and one of them fetched on its own
//! (`GET /v1/sessions/{id}/media/{ref}`).
//!
//! A media item's reference is where the session's stored history has it:
//! `<seq>/<part>` for a message's own media part (a pasted image, a
//! phone's photo, an imported one), `<seq>/<part>/<n>` for the `n`th item
//! a tool's result (or a hosted tool's) carries. `seq` is the message's
//! record seq, which never changes, so a reference stays good for as long
//! as the message is in the history (an undo hides it, and then it's 404).
//! A message without a record seq (a summary checkpoint) has no
//! references, nor does media the provider fetches from a URL.
//!
//! Both read the session's records without the blob store's bytes
//! ([`crate::store::Store::entries_light`]): a description reads a blob's
//! size and its first bytes, and a fetch reads the one blob it wants.

use super::http::{Request, Response};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use telchar_ai::{Media, Message, Part, Source};

/// How much of an image is read to find its dimensions.
pub const HEAD: usize = 64 * 1024;
/// The most one fetch sends: the blob store's limit for one item.
pub const MAX_FETCH: usize = crate::blob::MAX_BYTES;
/// Fetches the machine sends at once (each holds its bytes in memory);
/// more wait their turn.
pub const AT_ONCE: usize = 4;
/// How long one fetch's body may take to send before its stream is
/// reset.
pub const SEND_TIME: std::time::Duration = std::time::Duration::from_secs(120);

/// A gateway's [`AT_ONCE`] places to send media from. A fetch takes one
/// before it reads the item and keeps it until the last byte is written,
/// or the device stops reading; more fetches wait their turn, in order.
/// Each gateway has its own.
#[derive(Clone, Debug)]
pub struct Places {
    free: Arc<tokio::sync::Semaphore>,
    /// Places taken now and fetches waiting for one, counted apart from
    /// the semaphore so tests can check its bound.
    taken: Arc<AtomicUsize>,
    waiting: Arc<AtomicUsize>,
}

/// One of a gateway's [`Places`], given back when dropped.
pub struct Place {
    _permit: tokio::sync::OwnedSemaphorePermit,
    taken: Arc<AtomicUsize>,
}

impl Drop for Place {
    fn drop(&mut self) {
        self.taken.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Default for Places {
    fn default() -> Places {
        Places {
            free: Arc::new(tokio::sync::Semaphore::new(AT_ONCE)),
            taken: Default::default(),
            waiting: Default::default(),
        }
    }
}

impl Places {
    /// Wait for a place to send from.
    pub async fn take(&self) -> Option<Place> {
        // Counted down however the wait ends, a dropped request's too.
        struct Waiting<'a>(&'a AtomicUsize);
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::Relaxed);
            }
        }
        self.waiting.fetch_add(1, Ordering::Relaxed);
        let waiting = Waiting(&self.waiting);
        let permit = self.free.clone().acquire_owned().await;
        drop(waiting);
        let permit = permit.ok()?;
        self.taken.fetch_add(1, Ordering::Relaxed);
        Some(Place {
            _permit: permit,
            taken: self.taken.clone(),
        })
    }

    /// The places fetches hold now.
    #[cfg(test)]
    pub fn taken(&self) -> usize {
        self.taken.load(Ordering::Relaxed)
    }

    /// The fetches waiting for a place now.
    #[cfg(test)]
    pub fn waiting(&self) -> usize {
        self.waiting.load(Ordering::Relaxed)
    }
}

/// Whether the request asks for light loading: `?media=meta`. Without
/// `media` nothing changes; another value is 400.
pub fn wants_meta(req: &Request) -> Result<bool, Response> {
    match req.param("media") {
        None => Ok(false),
        Some("meta") => Ok(true),
        Some(_) => Err(Response::error(
            400,
            "bad_request",
            "media is \"meta\" (or left out for the media's data)",
        )),
    }
}

/// A stored session's messages up to record `upto`, as a snapshot gives
/// them, with their record seqs; a user's message also has `text` (see
/// [`super::rebuild::message_json`]), and `origin` when a message from
/// another agent started its turn ([`crate::relayed::stored_origin`],
/// D123). With `meta`, each media item is
/// described ([`describe`]) instead of carried.
pub fn stored(
    db: &crate::store::Store,
    id: &str,
    upto: i64,
    meta: bool,
) -> (Vec<Value>, Vec<Option<i64>>) {
    let entries = if meta {
        db.entries_light(id)
    } else {
        db.entries(id)
    };
    let entries: Vec<_> = entries
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.seq <= upto)
        .collect();
    let typed: std::collections::HashMap<i64, &str> = entries
        .iter()
        .filter_map(|e| match &e.record {
            crate::store::Record::Typed { seq, text } => Some((*seq, text.as_str())),
            _ => None,
        })
        .collect();
    // Whose words each prompt is, as Telchar marked it (D113), read for a
    // native window's copy through the stored message it copies (#340).
    let marks = crate::auto_mode::marks(&entries);
    let window = crate::store::window_sources(&entries, None);
    crate::store::history_with_seqs(&entries)
        .into_iter()
        .enumerate()
        .filter(|(_, (_, m))| !crate::runner::is_engine(m))
        .map(|(i, (s, m))| {
            let t = s.and_then(|s| typed.get(&s).copied());
            let mut v = super::rebuild::message_json(&m, t);
            // A turn a message from another agent started says whose it
            // was, as it did live (D123).
            let source = s.or_else(|| window.get(i).copied().flatten());
            let mark = source.and_then(|s| marks.get(&s)).map(|(k, _)| k.as_str());
            if let Some(o) = crate::relayed::stored_origin(&m, mark) {
                v["origin"] = o.json();
            }
            if meta {
                describe_all(db, &m, s, &mut v);
            }
            (v, s)
        })
        .unzip()
}

/// Put a description in place of each media item of `m` (as `v`).
fn describe_all(db: &crate::store::Store, m: &Message, seq: Option<i64>, v: &mut Value) {
    let at = |path: String| seq.map(|s| format!("{s}/{path}"));
    for (i, p) in m.parts.iter().enumerate() {
        let part = &mut v["parts"][i]["data"];
        match p {
            Part::Media(media) => *part = describe(db, media, at(i.to_string())),
            Part::ToolResult { media, .. } => {
                for (n, md) in media.iter().enumerate() {
                    part["media"][n] = describe(db, md, at(format!("{i}/{n}")));
                }
            }
            Part::Hosted(h) => {
                for (n, md) in h.result.iter().flat_map(|r| r.media.iter()).enumerate() {
                    part["result"]["media"][n] = describe(db, md, at(format!("{i}/{n}")));
                }
            }
            _ => {}
        }
    }
}

/// What's known of `m` without its data: `type`, and `name`, `bytes`,
/// `width` and `height` when they're known, with `ref` when it can be
/// fetched (`url` instead for media the provider fetches itself).
pub fn describe(db: &crate::store::Store, m: &Media, r: Option<String>) -> Value {
    let mut v = json!({"type": m.mime});
    if let Some(n) = &m.filename {
        v["name"] = json!(n);
    }
    let found = match &m.source {
        Source::Url(u) => match crate::blob::ref_hash(u) {
            Some(h) => db
                .blob_head(h, HEAD)
                .ok()
                .flatten()
                .map(|(_, bytes, head)| (bytes, head)),
            None => {
                v["url"] = json!(u);
                return v;
            }
        },
        Source::Base64(d) => crate::media::unbase64(d).map(|b| (b.len(), b)),
    };
    if let Some((bytes, head)) = found {
        v["bytes"] = json!(bytes);
        if let Some((w, h)) = dimensions(&m.mime, &head) {
            v["width"] = json!(w);
            v["height"] = json!(h);
        }
    }
    if let Some(r) = r {
        v["ref"] = json!(r);
    }
    v
}

/// An image's width and height from its first bytes, when they hold them.
pub fn dimensions(mime: &str, head: &[u8]) -> Option<(u32, u32)> {
    if !mime.to_ascii_lowercase().starts_with("image/") {
        return None;
    }
    // A JPEG's decoder wants the whole file; its frame header is enough.
    if head.starts_with(&[0xff, 0xd8]) {
        return jpeg_dimensions(head);
    }
    image::ImageReader::new(std::io::Cursor::new(head))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
        .filter(|(w, h)| *w > 0 && *h > 0)
}

/// A JPEG's width and height from its frame header (SOF0 to SOF15, not
/// DHT, JPG or DAC), found by walking its segments.
fn jpeg_dimensions(b: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2;
    loop {
        if *b.get(i)? != 0xff {
            return None;
        }
        while *b.get(i)? == 0xff {
            i += 1;
        }
        let m = *b.get(i)?;
        i += 1;
        match m {
            0x01 | 0xd0..=0xd7 => continue,
            0x00 | 0xd8 | 0xd9 | 0xda => return None,
            _ => {}
        }
        let l = b.get(i..i + 2)?;
        let len = u16::from_be_bytes([l[0], l[1]]) as usize;
        if len < 2 {
            return None;
        }
        if matches!(m, 0xc0..=0xcf) && !matches!(m, 0xc4 | 0xc8 | 0xcc) {
            let f = b.get(i + 3..i + 7)?;
            let h = u16::from_be_bytes([f[0], f[1]]) as u32;
            let w = u16::from_be_bytes([f[2], f[3]]) as u32;
            return (w > 0 && h > 0).then_some((w, h));
        }
        i += len;
    }
}

/// What a fetch found.
#[derive(Debug, PartialEq, Eq)]
pub enum Fetched {
    /// Its type (as a `Content-Type`) and bytes.
    Found(String, Vec<u8>),
    /// No such message, part or item, or one that isn't media, or media
    /// the machine doesn't have the bytes of.
    NotFound,
    /// Over [`MAX_FETCH`].
    TooLarge,
}

/// A reference's numbers: `seq`, `part` and, for a tool's result, `n`.
/// Plain decimal only, so a reference has one spelling.
pub fn parse_ref(path: &[&str]) -> Option<(i64, usize, Option<usize>)> {
    fn num(s: &str) -> Option<u64> {
        let ok = !s.is_empty()
            && s.len() <= 15
            && s.bytes().all(|b| b.is_ascii_digit())
            && (s == "0" || !s.starts_with('0'));
        ok.then(|| s.parse().ok()).flatten()
    }
    match path {
        [s, p] => Some((num(s)? as i64, num(p)? as usize, None)),
        [s, p, n] => Some((num(s)? as i64, num(p)? as usize, Some(num(n)? as usize))),
        _ => None,
    }
}

/// The media item `path` names in session `id`'s stored history.
pub fn fetch(db: &crate::store::Store, id: &str, path: &[&str]) -> Fetched {
    let Some((seq, part, n)) = parse_ref(path) else {
        return Fetched::NotFound;
    };
    let Ok(entries) = db.entries_light(id) else {
        return Fetched::NotFound;
    };
    let history = crate::store::history_with_seqs(&entries);
    let Some((_, m)) = history
        .iter()
        .find(|(s, m)| *s == Some(seq) && !crate::runner::is_engine(m))
    else {
        return Fetched::NotFound;
    };
    let media = match (m.parts.get(part), n) {
        (Some(Part::Media(md)), None) => Some(md),
        (Some(Part::ToolResult { media, .. }), Some(n)) => media.get(n),
        (Some(Part::Hosted(h)), Some(n)) => h.result.as_ref().and_then(|r| r.media.get(n)),
        _ => None,
    };
    let Some(media) = media else {
        return Fetched::NotFound;
    };
    let bytes = match &media.source {
        Source::Url(u) => {
            let Some(h) = crate::blob::ref_hash(u) else {
                // The provider fetches it; the machine never does.
                return Fetched::NotFound;
            };
            match db.blob_head(h, 0) {
                Ok(Some((_, size, _))) if size > MAX_FETCH => return Fetched::TooLarge,
                Ok(Some(_)) => {}
                _ => return Fetched::NotFound,
            }
            match db.blob(h) {
                Ok(Some((_, b))) => b,
                _ => return Fetched::NotFound,
            }
        }
        Source::Base64(d) => {
            if d.len() / 4 * 3 > MAX_FETCH + 3 {
                return Fetched::TooLarge;
            }
            match crate::media::unbase64(d) {
                Some(b) => b,
                None => return Fetched::NotFound,
            }
        }
    };
    if bytes.len() > MAX_FETCH {
        return Fetched::TooLarge;
    }
    Fetched::Found(content_type(&media.mime), bytes)
}

/// `mime` as a `Content-Type`: a `type/subtype` of token characters, lower
/// case, else `application/octet-stream` (a stored type never reaches the
/// response head unchecked).
pub fn content_type(mime: &str) -> String {
    let m = mime.trim().to_ascii_lowercase();
    let token = |s: &str| {
        !s.is_empty()
            && s.len() <= 64
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$&-^_.+".contains(&b))
    };
    match m.split_once('/') {
        Some((a, b)) if token(a) && token(b) => m,
        _ => "application/octet-stream".into(),
    }
}

/// A fetched item on its way: the bytes, held under one of the
/// gateway's [`Places`] until they're sent.
pub struct Sending {
    pub content_type: String,
    pub bytes: Vec<u8>,
    _place: Place,
}

impl Sending {
    pub fn new(content_type: String, bytes: Vec<u8>, place: Place) -> Sending {
        Sending {
            content_type,
            bytes,
            _place: place,
        }
    }

    /// The response's head.
    pub fn head(&self) -> String {
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: {}\r\ncontent-length: {}\r\nx-content-type-options: nosniff\r\ncache-control: private\r\nconnection: close\r\n\r\n",
            self.content_type,
            self.bytes.len()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A gateway's places: [`AT_ONCE`] taken, the next waits and gets one
    /// when one is given back; a wait that's dropped isn't counted; each
    /// gateway's places are its own.
    #[tokio::test]
    async fn places_bound_the_sends_and_come_back() {
        use std::future::Future;
        let places = Places::default();
        let mut held: Vec<Place> = vec![];
        for _ in 0..AT_ONCE {
            held.push(places.take().await.unwrap());
        }
        assert_eq!((places.taken(), places.waiting()), (AT_ONCE, 0));
        // Another gateway's aren't taken.
        let other = Places::default();
        let one = other.take().await.unwrap();
        assert_eq!((other.taken(), places.taken()), (1, AT_ONCE));
        drop(one);
        assert_eq!(other.taken(), 0);
        // The next waits; a dropped wait stops counting.
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        {
            let mut next = std::pin::pin!(places.take());
            assert!(next.as_mut().poll(&mut cx).is_pending());
            assert_eq!(places.waiting(), 1);
        }
        assert_eq!(places.waiting(), 0);
        // One given back: the next waiting gets it.
        let mut next = std::pin::pin!(places.take());
        assert!(next.as_mut().poll(&mut cx).is_pending());
        drop(held.pop());
        assert_eq!(places.taken(), AT_ONCE - 1);
        let std::task::Poll::Ready(Some(got)) = next.as_mut().poll(&mut cx) else {
            panic!("a place was free");
        };
        assert_eq!((places.taken(), places.waiting()), (AT_ONCE, 0));
        drop(got);
        held.clear();
        assert_eq!(places.taken(), 0);
    }

    #[test]
    fn references_have_one_spelling() {
        assert_eq!(parse_ref(&["12", "3"]), Some((12, 3, None)));
        assert_eq!(parse_ref(&["0", "0", "1"]), Some((0, 0, Some(1))));
        for bad in [
            &["", "1"][..],
            &["01", "1"],
            &["1", "-1"],
            &["+1", "1"],
            &["1", "1", "1", "1"],
            &["1"],
            &["1", "x"],
            &["1", "1 "],
            &["9999999999999999", "1"],
            &["1", "١"],
        ] {
            assert_eq!(parse_ref(bad), None, "{bad:?}");
        }
    }

    // A stored type can't put anything in the response's head.
    #[test]
    fn a_content_type_is_a_plain_type_or_octet_stream() {
        assert_eq!(content_type("image/PNG"), "image/png");
        assert_eq!(content_type("application/pdf"), "application/pdf");
        for bad in [
            "image/png\r\nset-cookie: x=1",
            "text/html; charset=utf-8",
            "image",
            "/png",
            "image/",
            "a/b/c",
            "imäge/png",
            "",
        ] {
            assert_eq!(content_type(bad), "application/octet-stream", "{bad:?}");
        }
    }

    #[test]
    fn dimensions_come_from_the_head() {
        let png = super::super::photo::tests::png(7, 5);
        assert_eq!(dimensions("image/png", &png), Some((7, 5)));
        let jpeg = super::super::photo::tests::jpeg(9, 4);
        assert_eq!(
            dimensions("image/jpeg", &jpeg[..jpeg.len() / 2]),
            Some((9, 4))
        );
        // Past a large metadata segment, as a camera's EXIF is.
        let mut tagged = jpeg[..2].to_vec();
        let app = vec![0u8; 60_000];
        tagged.extend_from_slice(&[0xff, 0xe1]);
        tagged.extend_from_slice(&((app.len() + 2) as u16).to_be_bytes());
        tagged.extend_from_slice(&app);
        tagged.extend_from_slice(&jpeg[2..]);
        assert_eq!(
            dimensions("image/jpeg", &tagged[..tagged.len().min(HEAD)]),
            Some((9, 4))
        );
        assert_eq!(
            dimensions("image/jpeg", &tagged[..50_000]),
            None,
            "not in the head"
        );
        assert_eq!(dimensions("application/pdf", &png), None);
        assert_eq!(dimensions("image/png", b"not an image"), None);
        assert_eq!(dimensions("image/png", &png[..10]), None);
    }

    // Bounded property test: no bytes, however mangled, panic the
    // description's dimension reader, and what it reports is non-zero.
    #[test]
    fn mangled_heads_never_panic() {
        use rand::{Rng, SeedableRng};
        let mut rng = rand::rngs::StdRng::seed_from_u64(61);
        let seeds = [
            super::super::photo::tests::png(6, 5),
            super::super::photo::tests::jpeg(12, 9),
        ];
        for _ in 0..500 {
            let mut b = seeds[rng.gen_range(0..seeds.len())].clone();
            for _ in 0..rng.gen_range(1..6) {
                match rng.gen_range(0..3) {
                    0 if !b.is_empty() => {
                        let i = rng.gen_range(0..b.len());
                        b[i] = rng.gen();
                    }
                    1 if b.len() > 2 => {
                        let n = rng.gen_range(1..b.len());
                        b.truncate(n);
                    }
                    _ => {
                        let i = rng.gen_range(0..=b.len());
                        b.insert(i, rng.gen());
                    }
                }
            }
            for mime in ["image/png", "image/jpeg"] {
                if let Some((w, h)) = dimensions(mime, &b) {
                    assert!(w > 0 && h > 0);
                }
            }
        }
    }

    // Bounded property test: no path, however odd, panics the parser, and
    // whatever it takes prints back as it came.
    #[test]
    fn odd_references_never_panic() {
        use rand::{Rng, SeedableRng};
        let mut rng = rand::rngs::StdRng::seed_from_u64(62);
        let pieces = [
            "0",
            "1",
            "9",
            "00",
            "-",
            "+",
            " ",
            "x",
            "é",
            "%2F",
            "18446744073709551616",
        ];
        for _ in 0..2000 {
            let n = rng.gen_range(0..5);
            let parts: Vec<String> = (0..n)
                .map(|_| {
                    (0..rng.gen_range(0..4))
                        .map(|_| pieces[rng.gen_range(0..pieces.len())])
                        .collect()
                })
                .collect();
            let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
            if let Some((s, p, n)) = parse_ref(&refs) {
                let mut back = vec![s.to_string(), p.to_string()];
                back.extend(n.map(|n| n.to_string()));
                assert_eq!(back, parts);
            }
        }
    }
}
