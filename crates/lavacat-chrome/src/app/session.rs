//! Navigation, tab commit and HTML §8 scheduling. A notice from an abandoned
//! navigation may free the worker but cannot install a frame or invoke a host.
use super::*;

fn blank(viewport: [f32; 2]) -> Navigation {
    Navigation {
        html: String::new(),
        base_url: "about:blank".into(),
        secure: false,
        viewport,
    }
}

impl BrowserApp {
    pub(super) fn resource_broker(&self) -> std::io::Result<ResourceBroker> {
        let fetcher = ReqwestFetcher::local(Duration::from_secs(10), self.access)
            .map_err(|_| std::io::Error::other("resource transport unavailable"))?;
        ResourceBroker::with_fetcher(Arc::new(CachedFetcher::new(fetcher)))
            .map_err(std::io::Error::other)
    }

    fn forget_document(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.activating = None;
        self.cancel_gesture();
        self.credentials.navigate("");
        self.media.clear();
        self.tasks.clear();
        self.pending = None;
        self.failure = None;
        self.frame = None;
        self.probe = None;
        self.timer = None;
        self.media_due = None;
        self.content_height = 0.;
        self.hover = Cursor::Default;
        self.container_hover = None;
        self.scrollbar = Scrollbar::new();
        self.pending_favicon = None;
        self.bar.set_favicon(None);
        if let Some(w) = &self.window {
            w.set_title("LavaCat");
        }
        self.update_cursor_icon();
    }

    pub(super) fn load(&mut self, url: &str) {
        self.forget_document();
        self.tab.scroll = 0.;
        self.tab.base.clear();
        self.bar.set_url(url);
        self.bar.set_loading(true);
        self.repaint();
        if url.starts_with("about:") {
            self.install_document(Ok((String::new(), "about:blank".into())));
            return;
        }
        if !self.access.allows(url) {
            self.reject_navigation();
            return;
        }
        let epoch = self.epoch;
        let proxy = self.proxy.clone();
        let fetcher = self.fetcher.clone();
        let url = url.to_owned();
        if let Err(err) = std::thread::Builder::new()
            .name("lavacat-document".into())
            .spawn(move || {
                let result = crate::resources::fetch_main(fetcher.as_ref(), &url);
                proxy(BackgroundEvent::PageLoaded { epoch, result });
            })
        {
            self.page_loaded(Err(err.to_string()));
        }
    }

    pub(super) fn page_loaded(&mut self, result: Result<(String, String), String>) {
        if let Ok((_, url)) = &result
            && (!self.access.allows(url) || !lavacat_webauthn::is_secure_context(url))
        {
            self.reject_navigation();
            return;
        }
        self.install_document(result);
    }

    fn reject_navigation(&mut self) {
        // Never forward the blocked address, response bytes or a credential
        // origin. Keep the history entry so back/forward/reload stay useful.
        let mut page = blank(self.viewport());
        page.html = "<!doctype html><title>网络访问受限 - 已阻止加载</title>\
            <body style='font-family:sans-serif;margin:32px'>\
            <h1>网络访问受限</h1><p>已阻止加载此页面，未执行页面脚本。</p>\
            <p>请返回上一页。仅调试构建可指定本机验收源。</p></body>"
            .into();
        self.tab.base.clone_from(&page.base_url);
        if let Some(window) = &self.window {
            window.set_title("网络访问受限 - 已阻止加载 - LavaCat");
        }
        self.pending = Some(Action::Open(page));
        self.repaint();
    }

    fn install_document(&mut self, result: Result<(String, String), String>) {
        let (html, base_url) = match result {
            Ok((html, url)) => {
                self.tab.history.replace_current(&url);
                if !self.bar.is_focused() {
                    self.bar.set_url(&url);
                }
                (html, url)
            }
            Err(error) => (
                error_page_html(self.tab.history.current(), &error),
                "about:blank".into(),
            ),
        };
        self.tab.base = base_url.clone();
        self.pending = Some(Action::Open(Navigation {
            html,
            secure: lavacat_webauthn::is_secure_context(&base_url),
            base_url,
            viewport: self.viewport(),
        }));
        self.repaint();
    }

    // HTML §4.6.6.6. One background job per window. Keep only the latest
    // candidate while a previous navigation's fetch or decoder is finishing.
    pub(super) fn favicon(&mut self, url: String) {
        self.pending_favicon = None;
        if let Some(image) = self.favicons.cached(&url) {
            self.bar.set_favicon(Some(image));
            self.repaint();
        } else if self.favicon_busy {
            self.pending_favicon = Some(url);
        } else {
            let epoch = self.epoch;
            let proxy = self.proxy.clone();
            let fetcher = self.fetcher.clone();
            let icons = self.worker.as_ref().map(|worker| worker.icons.clone());
            self.favicon_busy = std::thread::Builder::new()
                .name("lavacat-favicon".into())
                .spawn(move || {
                    // A failed decoder must also release the window's single slot.
                    let image = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        crate::resources::fetch_favicon_with_fallback(
                            fetcher.as_ref(),
                            &url,
                            |bytes| icons.as_ref()?.decode(bytes),
                        )
                    }))
                    .ok()
                    .flatten();
                    proxy(BackgroundEvent::FaviconReady { epoch, url, image });
                })
                .is_ok();
        }
    }

    pub(super) fn activate(&mut self, create: bool, close: bool) {
        if self.pending.is_some() || self.activating.is_some() || self.frame.is_none() {
            return;
        }
        let to = if create {
            if self.inactive.len() >= lavacat_jsrunner::MAX_BACKGROUND_PAGES {
                self.fail("Tab limit reached. Close a tab with Ctrl+W.".into());
                return;
            }
            self.next_tab
        } else if let Some(tab) = self.inactive.front() {
            tab.id
        } else {
            return;
        };
        self.cancel_gesture();
        self.activating = Some(Activation { to, create, close });
        self.pending = Some(Action::Activate {
            from: self.tab.id,
            to,
            create: create.then(|| blank(self.viewport())),
            close,
        });
    }

    // Do not alter the tab list or the visible origin before promotion succeeds.
    fn commit_tab(&mut self, activation: Activation) {
        self.forget_document();
        let next = if activation.create {
            self.next_tab += 1;
            Tab::blank(activation.to)
        } else {
            self.inactive
                .pop_front()
                .expect("checked tab before promotion")
        };
        let old = std::mem::replace(&mut self.tab, next);
        if !activation.close {
            self.inactive.push_back(old);
        }
        self.bar.blur();
        self.bar.set_url(self.tab.history.current());
        self.sync_history_flags();
        if activation.create {
            let _ = self.bar.handle(UiEvent::FocusAndSelect);
        }
    }

    pub(super) fn fail(&mut self, message: String) {
        eprintln!("lavacat: {message}");
        self.bar.set_loading(false);
        self.failure = Some(message);
        self.repaint();
    }

    pub(super) fn notice(&mut self, notice: Notice) {
        self.busy = false;
        if self.epoch != notice.generation {
            return;
        }
        let now = Instant::now();
        self.metrics = notice.metrics;
        // An earlier transaction may be completing with a tab command queued.
        let activation = if self.pending.is_none() {
            self.activating.take()
        } else {
            None
        };
        let output = match notice.result {
            Ok(page) => page,
            Err(err) => {
                if self.metrics.pid.is_none() && self.frame.is_some() {
                    // A page beyond the snapshot budget may require a real
                    // reload. Break crash loops and keep explicit F5 available.
                    if self
                        .recovery_reload
                        .is_none_or(|t| t.elapsed() > Duration::from_secs(30))
                    {
                        self.recovery_reload = Some(now);
                        self.activating = None;
                        self.reload();
                        return;
                    }
                    self.forget_document();
                }
                self.probe = self
                    .frame
                    .as_ref()
                    .map(|_| now + self.metrics.heartbeat_interval());
                self.fail(err.0);
                return;
            }
        };
        match notice.change {
            Change::Document => {
                if let Some(activation) = activation {
                    self.commit_tab(activation);
                }
                self.credentials.navigate(&self.tab.base);
                self.bar.set_loading(false);
                self.failure = None;
                self.repaint();
            }
            Change::Realm => {
                self.credentials.navigate(&self.tab.base);
                self.tasks.rebind();
                self.media.rebind();
                self.media_due = Some(now);
                self.failure = None;
                self.repaint();
            }
            Change::None => {}
        }
        if let Some(output) = output {
            if let Some(frame) = output.frame {
                self.content_height = frame.node(0).map_or(0., |n| n.rect()[3]);
                if frame.viewport() != self.viewport() {
                    self.tasks.push(Input::Resize(self.viewport()));
                }
                self.page_generation = self.page_generation.wrapping_add(1);
                self.frame = Some(frame);
                self.scroll_by(0.);
            }
            if self.activating.is_none() {
                self.effects(output.effects, now);
            }
        }
        if self.frame.is_some()
            && (self.probe.is_none_or(|t| t <= now) || notice.change != Change::None)
        {
            self.probe = Some(now + self.metrics.heartbeat_interval());
        }
        if self.panel {
            self.repaint();
        }
    }

    fn effects(&mut self, effects: PageEffects, now: Instant) {
        self.timer = effects
            .timer_ms
            .map(|delay| now + self.metrics.timer_delay(delay));
        if let Some(title) = effects.title
            && let Some(window) = &self.window
        {
            let title: String = title
                .chars()
                .filter(|c| !c.is_control())
                .take(200)
                .collect();
            if title.is_empty() {
                window.set_title("LavaCat");
            } else {
                window.set_title(&format!("{title} - LavaCat"));
            }
        }
        if let Some(url) = effects.favicon {
            self.favicon(url);
        }
        if let Some(hover) = effects.cursor {
            self.hover = hover;
            self.update_cursor_icon();
        }
        if effects.scroll_by != 0. && effects.scroll_by.is_finite() {
            self.scroll_by(effects.scroll_by);
        }
        let before = self.epoch;
        for (serial, allowed, text) in effects.keys {
            match self.tasks.default_action(serial, allowed) {
                Some(DefaultAction::Shortcut(shortcut)) => self.apply_shortcut(shortcut, text),
                Some(DefaultAction::Scroll(delta)) => self.scroll_by(delta),
                None => {}
            }
            if self.epoch != before {
                return;
            }
        }
        if let Some(url) = effects.navigate {
            self.navigate(&url);
            return;
        }
        if let Some(elements) = effects.media {
            self.media.sync(elements);
            self.media_due = Some(now);
        }
        let modal = self.credentials.prompt().is_some();
        for request in effects.requests {
            if request.operation == HostOperation::Media {
                self.media.submit(request, now);
                self.media_due = Some(now);
            } else {
                self.credentials.submit(request);
            }
        }
        if modal != self.credentials.prompt().is_some() {
            self.cancel_gesture();
            self.update_cursor_icon();
            self.repaint();
        }
    }

    fn poll_hosts(&mut self, now: Instant) {
        if self.credentials.busy() {
            let modal = self.credentials.prompt().is_some();
            for completion in self.credentials.poll() {
                self.tasks.push(Input::Complete(completion));
            }
            if modal != self.credentials.prompt().is_some() {
                self.update_cursor_icon();
                self.repaint();
            }
        }
        if self.media_due.is_some_and(|at| at <= now) {
            let tick = self.media.poll(now);
            self.media_due = tick.next.map(|d| now + d);
            if tick.redraw {
                self.repaint();
            }
            for delivery in tick.deliveries {
                self.tasks.push(match delivery {
                    Delivery::Task(task) => Input::Media(task),
                    Delivery::Completion(reply) => Input::Complete(reply),
                });
            }
        }
    }

    /// Poll devices even while IPC is in flight. Suppress runner clock wakes
    /// until its response wakes winit. Idle windows only have a health probe.
    pub(super) fn drive(&mut self, now: Instant) -> Option<Instant> {
        self.poll_hosts(now);
        if !self.busy {
            let action = self.pending.take().or_else(|| {
                self.frame.as_ref()?;
                if self.probe.is_some_and(|t| t <= now) {
                    self.probe = Some(now + self.metrics.heartbeat_interval());
                    Some(Action::Probe)
                } else if !self.tasks.is_empty() || self.timer.is_some_and(|t| t <= now) {
                    self.timer = None;
                    Some(Action::Turn(self.tasks.batch()))
                } else {
                    None
                }
            });
            if let Some(action) = action {
                if self
                    .worker
                    .as_ref()
                    .is_some_and(|w| w.submit(self.epoch, action).is_ok())
                {
                    self.busy = true;
                } else {
                    self.activating = None;
                    self.forget_document();
                    self.fail("Page process controller unavailable".into());
                }
            }
        }
        let auth = self
            .credentials
            .busy()
            .then(|| now + Duration::from_millis(10));
        let runner = if self.busy {
            None
        } else {
            [self.timer, self.probe].into_iter().flatten().min()
        };
        [self.media_due, auth, runner].into_iter().flatten().min()
    }
}
