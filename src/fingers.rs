//! Fingerprints: what a person can log in with instead of the password (the
//! Accounts page). The service fprintd keeps them, talks to the reader, and
//! asks through polkit for the password before it takes a new finger.

use gtk::glib::{self, Variant};
use gtk::gio;
use gtk::prelude::*;

const NAME: &str = "net.reactivated.Fprint";
const MANAGER: &str = "/net/reactivated/Fprint/Manager";
const DEVICE: &str = "net.reactivated.Fprint.Device";

/// fprintd's names, and those for people
pub const FINGERS: [(&str, &str); 10] = [
    ("right-index-finger", "Right Index Finger"),
    ("right-middle-finger", "Right Middle Finger"),
    ("right-ring-finger", "Right Ring Finger"),
    ("right-little-finger", "Right Little Finger"),
    ("right-thumb", "Right Thumb"),
    ("left-index-finger", "Left Index Finger"),
    ("left-middle-finger", "Left Middle Finger"),
    ("left-ring-finger", "Left Ring Finger"),
    ("left-little-finger", "Left Little Finger"),
    ("left-thumb", "Left Thumb"),
];

pub fn title(finger: &str) -> &str {
    FINGERS.iter().find(|(n, _)| *n == finger).map_or(finger, |(_, t)| t)
}

type R<T> = Result<T, String>;

/// A reader that is there.
#[derive(Clone, Debug, PartialEq)]
pub struct Reader {
    path: String,
    pub name: String,
    /// how often it looks at a new finger
    pub stages: u32,
    /// the finger is moved over it, not put on it
    pub swipe: bool,
}

/// What the reader says about a new finger.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// one more part of it is known
    Good,
    /// not that time, and why
    Again(&'static str),
    Done,
    Failed(&'static str),
}

fn step(result: &str, done: bool) -> Step {
    match result {
        "enroll-completed" => Step::Done,
        "enroll-stage-passed" => Step::Good,
        "enroll-duplicate" => Step::Failed("This finger is there already"),
        "enroll-data-full" => Step::Failed("The reader has no room for another finger"),
        "enroll-disconnected" => Step::Failed("The reader is gone"),
        _ if done => Step::Failed("The finger could not be read. Try it again, or another one"),
        "enroll-swipe-too-short" => Step::Again("That was too short. Move the whole finger over the reader"),
        "enroll-finger-not-centered" => Step::Again("Put the finger on the middle of the reader"),
        "enroll-remove-and-retry" => Step::Again("Lift the finger and try again"),
        _ => Step::Again("That was not clear. Try again"),
    }
}

#[derive(Clone, Copy)]
pub struct Fingers {
    /// the system's; a test has its own
    pub bus: gio::BusType,
}

impl Fingers {
    async fn call(&self, path: &str, method: &str, args: Option<Variant>) -> R<Variant> {
        let bus = gio::bus_get_future(self.bus).await.map_err(|e| e.message().to_string())?;
        let (interface, method) = method.rsplit_once('.').expect("Interface.Method");
        // somebody may be typing a password: no time limit
        bus.call_future(Some(NAME), path, interface, method, args.as_ref(), None, gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION, i32::MAX).await.map_err(|mut e| {
            gio::DBusError::strip_remote_error(&mut e);
            e.message().to_string()
        })
    }

    async fn device(&self, r: &Reader, method: &str, args: Option<Variant>) -> R<Variant> {
        self.call(&r.path, &format!("{DEVICE}.{method}"), args).await
    }

    pub async fn reader(&self) -> Option<Reader> {
        let all = self.call(MANAGER, "net.reactivated.Fprint.Manager.GetDevices", None).await.ok()?;
        let path = all.child_value(0).iter().next()?.str()?.to_string();
        let got = self.call(&path, "org.freedesktop.DBus.Properties.GetAll", Some((DEVICE,).to_variant())).await.ok()?;
        let all = glib::VariantDict::new(Some(&got.child_value(0)));
        let text = |k: &str| all.lookup::<String>(k).ok().flatten().unwrap_or_default();
        let stages = all.lookup::<i32>("num-enroll-stages").ok().flatten().unwrap_or(-1);
        Some(Reader { path, name: text("name"), stages: stages.max(1) as u32, swipe: text("scan-type") == "swipe" })
    }

    /// The fingers of the person who is logged in.
    pub async fn known(&self, r: &Reader) -> Vec<String> {
        // (none: that is an error)
        self.device(r, "ListEnrolledFingers", Some(("",).to_variant())).await.ok().and_then(|v| v.child_value(0).get()).unwrap_or_default()
    }

    /// With the reader for oneself.
    async fn with(&self, r: &Reader, what: impl std::future::Future<Output = R<()>>) -> R<()> {
        self.device(r, "Claim", Some(("",).to_variant())).await?;
        let done = what.await;
        let _ = self.device(r, "Release", None).await;
        done
    }

    pub async fn remove(&self, r: &Reader, finger: &str) -> R<()> {
        let args = Some((finger,).to_variant());
        self.with(r, async { self.device(r, "DeleteEnrolledFinger", args).await.map(|_| ()) }).await
    }

    /// Learn a finger. `said` hears every step; `stop` ends it before that.
    pub async fn add(&self, r: &Reader, finger: &str, said: impl Fn(Step) + 'static, stop: gio::Cancellable) -> R<()> {
        let bus = gio::bus_get_future(self.bus).await.map_err(|e| e.message().to_string())?;
        let ended = stop.clone();
        // (the replaced one of the same finger is fprintd's to forget)
        let signal = bus.signal_subscribe(Some(NAME), Some(DEVICE), Some("EnrollStatus"), Some(&r.path), None, gio::DBusSignalFlags::NONE, move |_, _, _, _, _, args| {
            let Some((result, done)) = args.get::<(String, bool)>() else { return };
            let s = step(&result, done);
            let last = matches!(s, Step::Done | Step::Failed(_));
            if !ended.is_cancelled() {
                said(s);
            }
            if last {
                ended.cancel();
            }
        });
        let args = Some((finger,).to_variant());
        let done = self
            .with(r, async {
                self.device(r, "EnrollStart", args).await?;
                stop.future().await;
                let _ = self.device(r, "EnrollStop", None).await;
                Ok(())
            })
            .await;
        bus.signal_unsubscribe(signal);
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps() {
        assert_eq!((step("enroll-completed", true), step("enroll-stage-passed", false)), (Step::Done, Step::Good));
        assert!(matches!(step("enroll-retry-scan", false), Step::Again(_)) && matches!(step("enroll-failed", true), Step::Failed(_)));
        assert!(matches!(step("something-new", false), Step::Again(_)) && matches!(step("something-new", true), Step::Failed(_)));
        assert_eq!((title("left-thumb"), title("any")), ("Left Thumb", "any"));
    }
}
