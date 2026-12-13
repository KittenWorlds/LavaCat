//! Browser-owned WebAuthn §5.1 task source. Each ceremony has a private return
//! channel, destroyed on navigation. No DOM, JS engine or UI object reaches the
//! worker. This client is top-level only. A page cannot select the test backend.
use lavacat_dom::{HostCompletion, HostError, HostOperation, HostRequest, HostRequestId};
use lavacat_paint::{Color, Command, Rect, Scene, TextGlyph};
use lavacat_text::{TextShaper, TextStyle};
use lavacat_webauthn::{Attachment, Cancellation, Ceremony, Error, Options};
use std::{sync::mpsc, time::Duration};

fn map_error(error: Error) -> HostError {
    match error {
        Error::Security => HostError::SecurityError,
        Error::Type => HostError::TypeError,
        Error::Data => HostError::DataError,
        Error::NotSupported => HostError::NotSupportedError,
        Error::NotAllowed => HostError::NotAllowedError,
        Error::InvalidState => HostError::InvalidStateError,
        Error::Constraint => HostError::ConstraintError,
        Error::Abort => HostError::AbortError,
        Error::Timeout => HostError::TimeoutError,
        Error::Unknown => HostError::UnknownError,
    }
}

/// UI text comes exclusively from the normalized origin and effective RP ID.
pub struct Prompt {
    /// ASCII origin including any non-default port.
    pub origin: String,
    /// Effective relying party.
    pub rp: String,
    /// Whether this is registration.
    pub creating: bool,
}

impl Prompt {
    fn card(w: f32, h: f32) -> Rect {
        let width = (w - 32.).clamp(0., 540.);
        Rect {
            x: (w - width) / 2.,
            y: ((h - 202.) / 2.).max(0.),
            width,
            height: 202.,
        }
    }
    fn button(w: f32, h: f32) -> Rect {
        let card = Self::card(w, h);
        Rect {
            x: card.x + (card.width - 144.).max(0.),
            y: card.y + 148.,
            width: 124.,
            height: 34.,
        }
    }
    /// Hit-test the exact browser-owned cancel button.
    pub fn cancel_hit(&self, w: f32, h: f32, (x, y): (f32, f32)) -> bool {
        let r = Self::button(w, h);
        x >= r.x && x <= r.x + r.width && y >= r.y && y <= r.y + r.height
    }
    /// Draw after the page and address bar (WebAuthn §14 UI considerations).
    pub fn draw(&self, shaper: &dyn TextShaper, scene: &mut Scene, w: f32, h: f32) {
        let card = Self::card(w, h);
        let button = Self::button(w, h);
        let white = Color::opaque(255, 255, 255);
        let text = Color::opaque(27, 37, 56);
        for (rect, color) in [
            (
                Rect {
                    x: 0.,
                    y: 0.,
                    width: w,
                    height: h,
                },
                Color {
                    r: 12,
                    g: 20,
                    b: 36,
                    a: 155,
                },
            ),
            (card, white),
            (button, Color::opaque(37, 74, 141)),
        ] {
            scene.commands.push(Command::FillRect { rect, color });
        }
        let x = card.x + 20.;
        let y = card.y;
        let title = if self.creating {
            "Create a passkey"
        } else {
            "Sign in with a passkey"
        };
        for (label, left, baseline, size, color) in [
            (title, x, y + 32., 19., text),
            (self.origin.as_str(), x, y + 62., 15., text),
            (self.rp.as_str(), x, y + 87., 15., text),
            (
                "Follow the system prompt or touch your security key.",
                x,
                y + 122.,
                14.,
                text,
            ),
            ("Cancel (Esc)", button.x + 16., button.y + 22., 14., white),
        ] {
            let style = TextStyle {
                families: vec!["sans-serif".into()],
                size,
            };
            if let Ok(run) = shaper.shape(label, &style) {
                // Right-align long DNS names so their registrable suffix remains visible.
                let right = card.x + card.width - 12.;
                let start = left.min(right - run.width);
                let glyphs = run
                    .glyphs
                    .iter()
                    .filter(|g| start + g.x >= card.x + 8.)
                    .map(|g| TextGlyph {
                        id: g.id,
                        x: start + g.x,
                        y: g.y,
                        font: g.font,
                    })
                    .collect();
                scene.commands.push(Command::DrawText {
                    glyphs,
                    baseline,
                    fonts: run.fonts,
                    size,
                    color,
                });
            }
        }
    }
}

struct Pending {
    id: HostRequestId,
    cancel: Cancellation,
    reply: mpsc::Receiver<Result<String, Error>>,
    prompt: Option<Prompt>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[derive(Clone, Default)]
struct Backends {
    #[cfg(windows)]
    window: isize,
    #[cfg(feature = "test-authenticator")]
    test: Option<std::sync::Arc<std::sync::Mutex<lavacat_webauthn::VirtualAuthenticator>>>,
}

impl Backends {
    fn available(&self) -> bool {
        #[cfg(feature = "test-authenticator")]
        let virtual_enabled = self.test.is_some();
        #[cfg(not(feature = "test-authenticator"))]
        let virtual_enabled = false;
        #[cfg(windows)]
        {
            virtual_enabled || lavacat_webauthn::WindowsHello::available()
        }
        #[cfg(not(windows))]
        {
            virtual_enabled
        }
    }

    fn run(&self, req: Ceremony, token: &Cancellation) -> Result<String, Error> {
        token.check()?;
        #[cfg(feature = "test-authenticator")]
        if let Some(test) = &self.test {
            let mut device = test.lock().map_err(|_| Error::Unknown)?;
            return req.execute(&mut *device, token)?.to_json();
        }
        #[cfg(windows)]
        if req.attachment() != Some(Attachment::CrossPlatform) && self.available() {
            let mut hello = lavacat_webauthn::WindowsHello::new(self.window);
            return req.execute(&mut hello, token)?.to_json();
        }
        if req.attachment() == Some(Attachment::Platform) {
            return Err(Error::NotAllowed);
        }
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        {
            let mut device = lavacat_webauthn::UsbAuthenticator::open(&req, token)?;
            req.execute(&mut device, token)?.to_json()
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            Err(Error::NotAllowed)
        }
    }
}

/// A browser session. Navigation changes the trusted final URL and cancels all
/// tasks. A virtual device, if explicitly enabled, is session-local.
#[derive(Default)]
pub struct Credentials {
    url: String,
    backends: Backends,
    pending: Option<Pending>,
    availability: Option<Pending>,
    done: Vec<HostCompletion>,
}

impl Credentials {
    /// Create for a browser-owned native window. Pass zero outside Windows.
    pub fn new(_window: isize) -> Self {
        let backends = Backends {
            #[cfg(windows)]
            window: _window,
            #[cfg(feature = "test-authenticator")]
            test: (std::env::var_os("LAVACAT_VIRTUAL_AUTHENTICATOR").as_deref()
                == Some(std::ffi::OsStr::new("1")))
            .then(Default::default),
        };
        Self {
            backends,
            ..Self::default()
        }
    }

    /// Explicit local-only test mode for the headless acceptance suite.
    #[cfg(feature = "test-authenticator")]
    pub fn for_tests() -> Self {
        let mut session = Self::default();
        session.backends.test = Some(Default::default());
        session
    }

    /// Invalidate outstanding work at navigation start. Supply the final URL
    /// only after the browser has resolved redirects and installed the page.
    pub fn navigate(&mut self, url: &str) {
        self.pending = None;
        self.availability = None;
        self.done.clear();
        self.url = url.to_owned();
    }
    /// Browser modal for the active ceremony. Capability queries are silent.
    pub fn prompt(&self) -> Option<&Prompt> {
        self.pending.as_ref()?.prompt.as_ref()
    }
    /// Whether the event loop must wake to check for completion.
    pub fn busy(&self) -> bool {
        !self.done.is_empty() || self.pending.is_some() || self.availability.is_some()
    }
    /// Abort the current ceremony (DOM §3.3). Drop the dedicated channel so
    /// later replies cannot settle a subsequent request.
    pub fn cancel(&mut self) {
        if let Some(job) = self.pending.take() {
            self.done.push(HostCompletion {
                id: job.id,
                result: Err(HostError::AbortError),
            });
        }
    }

    fn devices(&self) -> Backends {
        #[cfg(feature = "test-authenticator")]
        {
            let mut devices = self.backends.clone();
            // Check the URL host, never a prefix, path, RP override or userinfo.
            if !lavacat_webauthn::is_test_origin(&self.url) {
                devices.test = None;
            }
            devices
        }
        #[cfg(not(feature = "test-authenticator"))]
        {
            self.backends.clone()
        }
    }

    /// Accept one WebAuthn request. The controller must route media separately.
    pub fn submit(&mut self, request: HostRequest) {
        let id = request.id;
        if let Err(error) = self.start(request) {
            self.done.push(HostCompletion {
                id,
                result: Err(map_error(error)),
            });
        }
    }

    fn start(&mut self, request: HostRequest) -> Result<(), Error> {
        let id = request.id;
        let create = request.operation == HostOperation::CreateCredential;
        if request.operation == HostOperation::Abort {
            if self
                .pending
                .as_ref()
                .is_some_and(|p| Some(p.id) == request.payload.parse().ok())
            {
                self.cancel();
            }
            self.done.push(HostCompletion {
                id,
                result: Ok("null".into()),
            });
            return Ok(());
        }
        if !lavacat_webauthn::is_secure_context(&self.url) {
            return Err(Error::Security);
        }
        let (slot, ceremony) = match request.operation {
            HostOperation::PlatformAvailable => (false, None),
            HostOperation::CreateCredential | HostOperation::GetCredential => {
                let ceremony = Ceremony::from_json(
                    &self.url,
                    create,
                    &request.payload,
                    request.user_activation,
                )?;
                (true, Some(ceremony))
            }
            _ => return Err(Error::NotSupported),
        };
        let devices = self.devices();
        let slot = if slot {
            &mut self.pending
        } else {
            &mut self.availability
        };
        if slot.is_some() {
            return Err(Error::NotAllowed);
        }
        let prompt = ceremony.as_ref().map(|req| Prompt {
            origin: req.origin().into(),
            rp: req.rp_id().into(),
            creating: matches!(req.options(), Options::Create(_)),
        });
        let cancel = Cancellation::new(
            ceremony
                .as_ref()
                .map_or(Duration::from_secs(15), Ceremony::timeout),
        );
        let token = cancel.clone();
        let (tx, reply) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("lavacat-webauthn".into())
            .spawn(move || {
                let outcome = std::panic::catch_unwind(|| match ceremony {
                    Some(req) => devices.run(req, &token),
                    None => Ok(devices.available().to_string()),
                })
                .unwrap_or(Err(Error::Unknown));
                let _ = tx.send(outcome);
            })
            .map_err(|_| Error::Unknown)?;
        *slot = Some(Pending {
            id,
            cancel,
            reply,
            prompt,
        });
        Ok(())
    }

    /// Nonblocking HTML event-loop step. Always check the deadline before
    /// consuming queued data, even if a device ignored cancellation.
    pub fn poll(&mut self) -> Vec<HostCompletion> {
        for slot in [&mut self.pending, &mut self.availability] {
            let Some(job) = slot.as_ref() else {
                continue;
            };
            let result = match job.cancel.check() {
                Err(e) => Err(e),
                Ok(()) => match job.reply.try_recv() {
                    Ok(result) => result,
                    Err(mpsc::TryRecvError::Empty) => continue,
                    Err(mpsc::TryRecvError::Disconnected) => Err(Error::Unknown),
                },
            };
            self.done.push(HostCompletion {
                id: job.id,
                result: result.map_err(map_error),
            });
            *slot = None;
        }
        std::mem::take(&mut self.done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_abort_and_navigation_win_over_late_device_data() {
        for error in [
            HostError::TimeoutError,
            HostError::AbortError,
            HostError::UnknownError,
        ] {
            let mut session = Credentials::default();
            let (tx, reply) = mpsc::sync_channel(1);
            let token = Cancellation::new(if error == HostError::TimeoutError {
                Duration::ZERO
            } else {
                Duration::from_secs(30)
            });
            session.pending = Some(Pending {
                id: 3,
                cancel: token.clone(),
                reply,
                prompt: None,
            });
            if error == HostError::AbortError {
                session.cancel();
            }
            if error == HostError::UnknownError {
                session.navigate("https://example.com");
                assert!(tx.send(Ok("true".into())).is_err());
                assert!(session.poll().is_empty());
            } else {
                let _ = tx.send(Ok("true".into()));
                let completion = session.poll().pop().unwrap();
                assert_eq!(completion.result, Err(error));
            }
            assert_eq!(token.check(), Err(Error::Abort));
            assert!(!session.busy());
        }
    }

    #[test]
    fn modal_geometry_and_error_categories() {
        let p = Prompt {
            origin: "https://login.example.com".into(),
            rp: "example.com".into(),
            creating: false,
        };
        let r = Prompt::button(720., 540.);
        assert!(p.cancel_hit(720., 540., (r.x + 4., r.y + 8.)));
        assert!(!p.cancel_hit(720., 540., (r.x - 2., r.y)));
        let mut scene = Scene::default();
        p.draw(
            &lavacat_text::ParleyTextShaper::new(),
            &mut scene,
            720.,
            540.,
        );
        assert!(
            scene
                .commands
                .iter()
                .any(|cmd| matches!(cmd,Command::FillRect{rect,..} if *rect==r))
        );
        assert_eq!(map_error(Error::Constraint), HostError::ConstraintError);
        assert_eq!(map_error(Error::InvalidState), HostError::InvalidStateError);
    }

    #[cfg(feature = "test-authenticator")]
    #[test]
    fn test_device_never_selected_by_unrelated_domains() {
        let mut c = Credentials::for_tests();
        for url in [
            "https://localhost.evil.org",
            "https://localhost@example.org",
            "https://example.org/localhost",
            "http://[::1]",
        ] {
            c.navigate(url);
            assert!(c.devices().test.is_none());
        }
        c.navigate("http://localhost:8472/");
        assert!(c.devices().test.is_some());
    }
}
