//! Where a turn's asks go when one session serves messages over more than
//! one transport (D126): a headless agent on the local bus and on tailbus
//! asks each request's own sender, over the transport that request came
//! by.
//!
//! Each transport that can ask a request's sender gives a [`Route`]: an
//! asker and questioner that knows whether the running turn serves one of
//! its requests ([`Route::serving`]). A [`Router`] is the session's asker
//! and questioner: it hands each permission or question to the route that
//! serves the running turn, and, when none does (a turn for a response or
//! a notice), to its first route, whose refusal then says nobody can
//! answer. Nothing here names a transport.

use crate::permission::{Asker, Reply, Request};
use crate::question::{Answers, Prompt, Questioner};
use crate::race::Race;
use std::sync::Arc;

/// One transport's asks: they go to the sender of the request the running
/// turn serves, when it serves one of this transport's.
pub trait Route: Asker + Questioner {
    /// Whether the running turn serves a request this route asks the
    /// sender of.
    fn serving(&self) -> bool;
}

/// The session's asker and questioner over several [`Route`]s.
pub struct Router {
    routes: Vec<Arc<dyn Route>>,
}

impl Router {
    /// Routes in order: the first answers when none serves the turn.
    /// `routes` must not be empty.
    pub fn new(routes: Vec<Arc<dyn Route>>) -> Arc<Router> {
        assert!(!routes.is_empty(), "a router needs a route");
        Arc::new(Router { routes })
    }

    /// The route that serves the running turn, else the first.
    fn pick(&self) -> &Arc<dyn Route> {
        self.routes
            .iter()
            .find(|r| r.serving())
            .unwrap_or(&self.routes[0])
    }
}

impl Asker for Router {
    fn ask(&self, req: &Request) -> Reply {
        Asker::ask(&**self.pick(), req)
    }

    fn ask_for(&self, req: &Request, by: &str) -> Reply {
        Asker::ask_for(&**self.pick(), req, by)
    }

    fn ask_racing(&self, req: &Request, by: Option<&str>, race: &Race<Reply>) -> Option<Reply> {
        Asker::ask_racing(&**self.pick(), req, by, race)
    }
}

impl Questioner for Router {
    fn ask(&self, prompts: &[Prompt]) -> Option<Vec<Vec<String>>> {
        Questioner::ask(&**self.pick(), prompts)
    }

    fn ask_racing(&self, prompts: &[Prompt], race: &Race<Answers>) -> Option<Answers> {
        Questioner::ask_racing(&**self.pick(), prompts, race)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Fake {
        on: AtomicBool,
        says: &'static str,
    }

    impl Asker for Fake {
        fn ask(&self, _: &Request) -> Reply {
            Reply::Reject(Some(self.says.into()))
        }
    }

    impl Questioner for Fake {
        fn ask(&self, _: &[Prompt]) -> Option<Vec<Vec<String>>> {
            Some(vec![vec![self.says.into()]])
        }
    }

    impl Route for Fake {
        fn serving(&self) -> bool {
            self.on.load(Ordering::SeqCst)
        }
    }

    fn req() -> Request {
        Request {
            action: "shell".into(),
            resources: vec!["ls".into()],
            save: vec![],
            title: "ls".into(),
            access: None,
        }
    }

    /// Each ask goes to the route serving the turn; with none serving, to
    /// the first, which refuses for want of anyone to ask.
    #[test]
    fn an_ask_goes_to_the_route_serving_the_turn() {
        let a = Arc::new(Fake {
            on: AtomicBool::new(false),
            says: "first",
        });
        let b = Arc::new(Fake {
            on: AtomicBool::new(false),
            says: "second",
        });
        let r = Router::new(vec![a.clone(), b.clone()]);
        assert_eq!(Asker::ask(&*r, &req()), Reply::Reject(Some("first".into())));
        b.on.store(true, Ordering::SeqCst);
        assert_eq!(
            Asker::ask(&*r, &req()),
            Reply::Reject(Some("second".into()))
        );
        assert_eq!(
            Questioner::ask(&*r, &[]),
            Some(vec![vec!["second".to_string()]])
        );
        b.on.store(false, Ordering::SeqCst);
        a.on.store(true, Ordering::SeqCst);
        assert_eq!(
            Questioner::ask(&*r, &[]),
            Some(vec![vec!["first".to_string()]])
        );
    }
}
