use super::*;
use crate::{Actions, Origin, Scope, Target};
use std::sync::Mutex;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scenario {
    Ready,
    Cancel,
    Revoke,
    Disable,
    Binding,
    BindError,
    ReadError,
    RunningError,
    Stopping,
}
struct Fake {
    original: Request,
    request: Mutex<Request>,
    scenario: Scenario,
    held: Mutex<bool>,
    log: Mutex<Vec<&'static str>>,
}
impl Fake {
    fn new(scenario: Scenario) -> Self {
        let request = Request::restore_with_events(
            Uuid::now_v7(),
            Origin::Webhook(Uuid::now_v7()),
            "test".into(),
            Target {
                binding: Binding {
                    task_id: Uuid::now_v7(),
                    account_id: Uuid::now_v7(),
                    root_id: "0".into(),
                    root_path: "/".into(),
                    generation: 1,
                    revision: "a".repeat(64),
                },
                directory_id: "10".into(),
                relative_path: "Movie".into(),
            },
            State::Waiting,
            None,
            false,
            Scope::Subtree,
            Actions::Upsert,
            None,
            None,
            None,
        )
        .unwrap();
        Self {
            original: request.clone(),
            request: Mutex::new(request),
            scenario,
            held: Mutex::new(false),
            log: Mutex::new(vec![]),
        }
    }
    fn event(&self, event: &'static str) {
        self.log.lock().unwrap().push(event);
    }
}
#[async_trait::async_trait]
impl Store for Fake {
    async fn find(&self, _: Uuid, _: &str) -> Result<Option<Request>, Error> {
        unreachable!()
    }
    async fn accept(&self, _: Uuid, _: &str, _: &Target) -> Result<Request, Error> {
        unreachable!()
    }
    async fn get(&self, _: Uuid) -> Result<Option<Request>, Error> {
        if self.scenario == Scenario::ReadError {
            return Err(Error::Unavailable);
        }
        Ok(Some(self.request.lock().unwrap().clone()))
    }
    async fn authorized(&self, _: &Request) -> Result<bool, Error> {
        Ok(self.scenario != Scenario::Revoke)
    }
    async fn update(&self, _: Uuid, state: State, issue: Option<Issue>) -> Result<(), Error> {
        if state == State::Running && self.scenario == Scenario::RunningError {
            return Err(Error::Unavailable);
        }
        if state != State::Running {
            assert!(!*self.held.lock().unwrap());
        }
        self.event(if state == State::Running {
            "running"
        } else {
            "settled"
        });
        let mut request = self.request.lock().unwrap();
        request.state = state;
        request.issue = issue;
        Ok(())
    }
}
#[async_trait::async_trait]
impl Materializer for Fake {
    async fn binding(&self, _: Uuid) -> Result<(Binding, bool), Error> {
        let mut binding = self.original.target().binding.clone();
        if self.scenario == Scenario::Binding {
            binding.generation += 1;
        }
        Ok((binding, self.scenario != Scenario::Disable))
    }
    async fn completed(&self, _: &Request) -> Result<Option<Completion>, Error> {
        Ok(None)
    }
    async fn busy(&self, _: Uuid) -> Result<bool, Error> {
        Ok(false)
    }
    async fn verify(&self, _: &Request) -> Result<(), VerificationError> {
        Ok(())
    }
    async fn cancel(&self, _: &Request) -> Result<bool, Error> {
        assert!(
            !*self.held.lock().unwrap(),
            "cancel must reacquire an already released task"
        );
        self.event("cancel");
        Ok(true)
    }
    async fn start(&self, request: &Request) -> Result<(), Error> {
        start_reserved(self, self, request).await
    }
}
#[async_trait::async_trait]
impl RunExecutor for Fake {
    type Reservation = ();
    async fn reserve(&self, _: &Request) -> Result<Admission<()>, VerificationError> {
        *self.held.lock().unwrap() = true;
        self.event("reserve");
        if self.scenario == Scenario::Cancel {
            self.request.lock().unwrap().cancel_requested = true;
        }
        Ok(Admission::Reserved(()))
    }
    async fn bind(&self, _: &Request) -> Result<(), Error> {
        if self.scenario == Scenario::BindError {
            Err(Error::Unavailable)
        } else {
            Ok(())
        }
    }
    async fn release(&self, _: ()) -> Result<(), Error> {
        assert!(*self.held.lock().unwrap());
        self.event("release");
        *self.held.lock().unwrap() = false;
        Ok(())
    }
    fn launch(&self, _: (), _: Uuid) -> Result<(), ()> {
        self.event("launch");
        if self.scenario == Scenario::Stopping {
            Err(())
        } else {
            Ok(())
        }
    }
}
#[tokio::test]
async fn cancellation_and_revocation_release_before_settlement() {
    for scenario in [Scenario::Cancel, Scenario::Revoke] {
        let fake = Fake::new(scenario);
        start_reserved(&fake, &fake, &fake.original).await.unwrap();
        assert_eq!(
            *fake.log.lock().unwrap(),
            ["reserve", "release", "cancel", "settled"]
        );
        assert_eq!(fake.request.lock().unwrap().state(), State::Cancelled);
    }
}
#[tokio::test]
async fn policy_changes_release_without_launch_and_keep_the_original_request() {
    for (scenario, state, issue) in [
        (Scenario::Disable, State::Waiting, Issue::Disabled),
        (Scenario::Binding, State::NeedsReview, Issue::BindingChanged),
    ] {
        let fake = Fake::new(scenario);
        start_reserved(&fake, &fake, &fake.original).await.unwrap();
        assert_eq!(*fake.log.lock().unwrap(), ["reserve", "release", "settled"]);
        let request = fake.request.lock().unwrap();
        assert_eq!(request.state(), state);
        assert_eq!(request.issue(), Some(issue));
        assert_eq!(request.target(), fake.original.target());
    }
}
#[tokio::test]
async fn post_reservation_errors_always_release_ownership() {
    for scenario in [
        Scenario::BindError,
        Scenario::ReadError,
        Scenario::RunningError,
    ] {
        let fake = Fake::new(scenario);
        assert_eq!(
            start_reserved(&fake, &fake, &fake.original).await,
            Err(Error::Unavailable)
        );
        assert_eq!(*fake.log.lock().unwrap(), ["reserve", "release"]);
        assert!(!*fake.held.lock().unwrap());
    }
}
#[tokio::test]
async fn launch_owns_the_reservation_and_shutdown_returns_it_before_waiting() {
    let fake = Fake::new(Scenario::Ready);
    start_reserved(&fake, &fake, &fake.original).await.unwrap();
    assert_eq!(*fake.log.lock().unwrap(), ["reserve", "running", "launch"]);
    assert!(*fake.held.lock().unwrap());
    let fake = Fake::new(Scenario::Stopping);
    start_reserved(&fake, &fake, &fake.original).await.unwrap();
    assert_eq!(
        *fake.log.lock().unwrap(),
        ["reserve", "running", "launch", "release", "settled"]
    );
    assert_eq!(fake.request.lock().unwrap().issue(), Some(Issue::Stopping));
    assert!(!*fake.held.lock().unwrap());
}
