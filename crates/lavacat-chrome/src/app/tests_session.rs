//! Run the window controller without starting winit or an OS graphics surface.
use super::*;
use std::sync::mpsc;

fn app() -> BrowserApp {
    BrowserApp::new(Arc::new(|_| true), LocalAccess::default()).unwrap()
}

#[test]
fn favicon_completion_respects_generation_and_drops_obsolete_work() {
    use lavacat_paint::Image;
    let mut app = app();
    let url = "https://example.test/icon.svg".to_string();
    let old = app.epoch;
    app.favicon_busy = true;
    app.favicon("https://example.test/first.svg".into());
    app.favicon(url.clone());
    assert_eq!(app.pending_favicon.as_deref(), Some(url.as_str()));
    app.load("about:blank");
    assert!(app.pending_favicon.is_none());
    assert!(app.favicon_busy);
    let image = Arc::new(Image::new(1, 1, vec![7; 4]));
    app.receive(BackgroundEvent::FaviconReady {
        epoch: old,
        url: url.clone(),
        image: Some(image.clone()),
    });
    assert!(app.favicons.cached(&url).is_none());
    assert!(!app.favicon_busy);

    app.favicon_busy = true;
    app.receive(BackgroundEvent::FaviconReady {
        epoch: app.epoch,
        url: url.clone(),
        image: None,
    });
    assert!(!app.favicon_busy);
    assert!(app.favicons.cached(&url).is_none());
    app.favicon_busy = true;
    app.receive(BackgroundEvent::FaviconReady {
        epoch: app.epoch,
        url: url.clone(),
        image: Some(image.clone()),
    });
    app.favicon(url.clone());
    assert!(!app.favicon_busy);
    assert!(Arc::ptr_eq(&app.favicons.cached(&url).unwrap(), &image));
}

#[test]
fn navigation_ignores_abandoned_loads_and_never_installs_the_requested_rp_before_redirect() {
    let mut app = BrowserApp::new(
        Arc::new(|_| true),
        LocalAccess::only("http://localhost:18472").unwrap(),
    )
    .unwrap();
    app.tab.history.push("http://example.invalid/");
    app.busy = true;
    app.load("about:blank");
    let epoch = app.epoch;
    app.receive(BackgroundEvent::PageLoaded {
        epoch: epoch - 1,
        result: Ok(("<script>0</script>".into(), "https://wrong.test".into())),
    });
    app.notice(Notice {
        generation: epoch - 1,
        change: Change::Document,
        result: Err(lavacat_jsrunner::RunnerError("abandoned".into())),
        metrics: Metrics::default(),
    });
    assert!(!app.busy && app.failure.is_none());
    assert_eq!(app.tab.base, "about:blank");
    assert!(matches!(
        app.pending,
        Some(Action::Open(Navigation { secure: false, .. }))
    ));
    app.receive(BackgroundEvent::PageLoaded {
        epoch,
        result: Ok(("test".into(), "http://localhost:18472/index".into())),
    });
    assert_eq!(app.tab.history.current(), "http://localhost:18472/index");
    assert!(matches!(
        app.pending,
        Some(Action::Open(Navigation { secure: true, .. }))
    ));
    app.page_loaded(Err("network failure".into()));
    assert_eq!(app.tab.base, "about:blank");
    assert!(matches!(
        app.pending,
        Some(Action::Open(Navigation { secure: false, .. }))
    ));
}

#[test]
fn failed_tab_activation_keeps_history_and_the_committed_origin() {
    let mut app = app();
    app.tab.base = "https://first.test".into();
    app.tab.history.push(app.tab.base.clone());
    app.tab.scroll = 246.;
    app.inactive.push_back(Tab::blank(2));
    let activation = Activation {
        to: 2,
        create: false,
        close: false,
    };
    app.activating = Some(activation);
    app.notice(Notice {
        generation: 0,
        change: Change::None,
        result: Err(lavacat_jsrunner::RunnerError("promotion failed".into())),
        metrics: Metrics::default(),
    });
    assert_eq!(app.tab.history.current(), "https://first.test");
    assert_eq!(app.tab.base, "https://first.test");
    assert_eq!(app.inactive.len(), 1);
    assert!(app.activating.is_none());
    app.activating = Some(activation);
    app.notice(Notice {
        generation: 0,
        change: Change::Document,
        result: Ok(None),
        metrics: Metrics::default(),
    });
    assert_eq!(app.tab.id, 2);
    assert_eq!(app.inactive[0].scroll, 246.);
    assert!(app.failure.is_none());
}

#[test]
fn controller_wakeups_are_suppressed_while_a_turn_is_in_flight() {
    let mut app = app();
    let now = Instant::now();
    assert!(app.drive(now).is_none());
    app.timer = Some(now + Duration::from_millis(60));
    app.probe = Some(now + Duration::from_secs(1));
    assert_eq!(app.drive(now), app.timer);
    app.busy = true;
    assert!(app.drive(now).is_none());
    app.media_due = Some(now + Duration::from_millis(20));
    assert_eq!(app.drive(now), app.media_due);
}

struct Harness {
    app: BrowserApp,
    rx: mpsc::Receiver<BackgroundEvent>,
}

impl Harness {
    fn new() -> Self {
        let path = std::path::PathBuf::from(std::env::var_os("LAVACAT_TEST_RUNNER").unwrap());
        let (tx, rx) = mpsc::channel();
        let mut app = BrowserApp::new(
            Arc::new(move |event| tx.send(event).is_ok()),
            LocalAccess::only("http://localhost:18472").unwrap(),
        )
        .unwrap();
        let proxy = app.proxy.clone();
        let renderer = Arc::new(RenderThread::spawn(
            Arc::new(lavacat_paint::VelloCpuRasterizer::new()),
            Arc::new(|| {}),
        ));
        app.worker = Some(
            Worker::spawn_with_broker(
                path.parent().unwrap().to_owned(),
                renderer,
                app.resource_broker().unwrap(),
                move |notice| proxy(BackgroundEvent::Runner(Box::new(notice))),
            )
            .unwrap(),
        );
        Self { app, rx }
    }
    fn until(&mut self, condition: impl Fn(&BrowserApp) -> bool) {
        let stop = Instant::now() + Duration::from_secs(30);
        loop {
            if self.app.metrics.pid.is_some() {
                assert_eq!(self.app.metrics.isolated, cfg!(target_os = "linux"));
            }
            if condition(&self.app) {
                return;
            }
            let now = Instant::now();
            assert!(
                now < stop && self.app.failure.is_none(),
                "timeout or error {:?} with {:?}: {}",
                self.app.failure,
                self.app.metrics,
                content(&self.app)
            );
            let next = self.app.drive(now).unwrap_or(stop).min(stop);
            if let Ok(event) = self.rx.recv_timeout(next.saturating_duration_since(now)) {
                self.app.receive(event);
            }
        }
    }

    fn text(&mut self, s: &str) {
        self.until(|a| content(a).contains(s));
    }
    fn click(&mut self, label: &str) {
        let [x, y, w, h] = self
            .app
            .frame
            .as_ref()
            .unwrap()
            .nodes()
            .find(|n| n.text().trim() == label)
            .unwrap_or_else(|| panic!("missing {label}: {}", content(&self.app)))
            .rect();
        let p = Pointer {
            client: [x + w.min(24.) / 2., y + h / 2.],
            ..Default::default()
        };
        self.app.tasks.push(Input::Pointer(PointerPhase::Down, p));
        self.app.tasks.push(Input::Pointer(PointerPhase::Up, p));
    }
}

fn content(app: &BrowserApp) -> String {
    app.frame
        .iter()
        .flat_map(|f| f.nodes())
        .map(|n| n.text().to_owned())
        .collect()
}

#[test]
#[ignore = "requires installed QuickJS and Boa distributions"]
fn page_timers_cancellation_switch_and_tabs_use_the_window_task_queue() {
    let mut h = Harness::new();
    h.app.page_loaded(Ok((
        include_str!("../../../../tools/acceptance/pages/jsrunner.html").into(),
        "http://localhost:18472/jsrunner.html".into(),
    )));
    h.text("定时器已触发");
    h.click("计数加一");
    h.text("当前计数　1");
    h.app.tasks.key(
        KeyInput {
            serial: 0,
            key: "ArrowDown".into(),
            code: "ArrowDown".into(),
            down: true,
            modifiers: Default::default(),
            action: KeyAction::None,
            repeat: false,
        },
        Some(DefaultAction::Scroll(40.)),
    );
    h.text("ArrowDown canceled");
    assert_eq!(h.app.tab.scroll, 0.);
    h.app.pending = Some(Action::Cycle);
    h.until(|a| a.metrics.switches == 1);
    assert_eq!(h.app.metrics.engine, "boa");
    h.click("计数加一");
    h.text("当前计数　2");
    h.app.activate(true, false);
    h.until(|a| a.tab.id == 2);
    assert_eq!(h.app.inactive.len(), 1);
    h.app.activate(false, true);
    h.until(|a| a.tab.id == 1);
    h.text("当前计数　2");
    assert!(h.app.inactive.is_empty());
    assert_eq!(h.app.metrics.script_errors, 0);
}

#[cfg(feature = "test-authenticator")]
#[test]
#[ignore = "requires installed runners and the explicit virtual authenticator feature"]
fn virtual_credentials_cross_the_accepted_origin_and_page_process_boundary() {
    let mut h = Harness::new();
    h.app.credentials = Credentials::for_tests();
    for engine in ["quickjs-ng", "boa"] {
        if engine == "boa" {
            h.app.pending = Some(Action::Cycle);
            h.until(|a| a.metrics.engine == "boa");
        }
        h.app.load("about:blank");
        h.app.page_loaded(Ok((
            include_str!("../../../../tools/acceptance/pages/webauthn.html").into(),
            "http://localhost:18472/webauthn.html".into(),
        )));
        h.text("等待操作");
        assert_eq!(h.app.metrics.engine, engine);
        for (button, outcome) in [
            ("注册", "注册成功"),
            ("登录", "登录成功"),
            ("测试错误域名", "SecurityError"),
            ("测试取消", "AbortError"),
        ] {
            h.click(button);
            h.until(|a| {
                a.frame
                    .as_ref()
                    .is_some_and(|f| f.nodes().any(|n| n.text().trim() == outcome))
            });
            assert!(h.app.credentials.prompt().is_none());
        }
        assert_eq!(h.app.metrics.script_errors, 0);
    }
}

#[cfg(feature = "media-tests")]
#[test]
#[ignore = "requires runner, HTTP fixture server and the native decoder"]
fn native_playback_and_realm_replacement_preserve_browser_owned_pictures() {
    let mut h = Harness::new();
    h.app.media = MediaHost::for_tests(
        h.app.fetcher.clone(),
        std::env::var_os("LAVACAT_MEDIA_DECODER").unwrap().into(),
    );
    h.app
        .navigate(&std::env::var("LAVACAT_MEDIA_PAGE").unwrap());
    h.text("NotAllowedError");
    h.text("loadedmetadata");
    h.click("播放");
    h.text("播放已开始");
    h.until(|a| !a.media.pictures().is_empty());
    h.click("暂停");
    h.text("pause");
    h.click("跳到 1 秒");
    h.text("seeked");
    h.app.pending = Some(Action::Cycle);
    h.until(|a| a.metrics.engine == "boa");
    assert!(!h.app.media.pictures().is_empty());
    h.click("播放");
    h.text("ended");
    assert_eq!(h.app.metrics.script_errors, 0);
    h.app.load("about:blank");
    assert!(h.app.media.pictures().is_empty() && h.app.media_due.is_none());
    h.until(|a| a.frame.is_some());
    assert!(content(&h.app).is_empty());
}

#[test]
fn restricted_navigation_stops_before_fetch_and_displays_a_trusted_notice() {
    let mut app = app();
    let target = "https://public.invalid/never-request-this";
    app.navigate(target);
    let Some(Action::Open(page)) = &app.pending else {
        panic!("expected an immediate internal rejection");
    };
    assert_eq!(app.tab.history.current(), target);
    assert_eq!(page.base_url, "about:blank");
    assert!(!page.secure);
    assert!(page.html.contains("网络访问受限"));
    assert!(!page.html.contains(target));
    assert!(!page.html.contains("<script"));
}

#[test]
fn an_unapproved_document_result_never_becomes_a_page_or_credential_origin() {
    let mut app = app();
    app.page_loaded(Ok((
        "<script>untrusted()</script>".into(),
        "https://unapproved.invalid/final".into(),
    )));
    let Some(Action::Open(page)) = &app.pending else {
        panic!("expected an internal rejection");
    };
    assert!(!page.html.contains("untrusted"));
    assert!(!page.secure);
    assert_eq!(app.tab.base, "about:blank");
    assert_eq!(app.tab.history.current(), "about:blank");
}
