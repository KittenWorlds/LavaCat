//! winit dispatches native input and presents a single composited Pixmap.
//! Only the runner knows the DOM, script state and hit-test tree. The browser
//! owns navigation, media devices, credential UI and the final clipboard write.
use crate::media::{Delivery, MediaHost};
use crate::render::{RenderError, RenderThread, SharedFrame};
use crate::runner::{Action, Change, Metrics, Notice, Worker};
use crate::webauthn::Credentials;
use lavacat_dom::HostOperation;
use lavacat_jsrunner::{
    Cursor, Input, KeyAction, KeyInput, LayoutFrame, Mode, Modifiers, Navigation, PageEffects,
    Pointer, PointerPhase, ResourceBroker,
};
use lavacat_paint::{Pixmap, Scene, Size};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tasks::{DefaultAction, Tasks};
use winit::event_loop::ControlFlow;
mod events;
mod panel;
mod session;
mod tasks;
#[cfg(test)]
mod tests_session;
use lavacat_network::{CachedFetcher, LocalAccess, NetworkFetcher, ReqwestFetcher};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{CursorIcon, Window, WindowId};

use crate::history::History;
use crate::scrollbar::{self, ScrollGeometry, Scrollbar, ScrollbarHit};
use crate::ui::{self, AddressBar, BAR_HEIGHT, BarCommand, CaretDirection, UiEvent};

/// 滚轮一格（LineDelta 1.0）对应的滚动距离，px。
const WHEEL_LINE_PX: f32 = 40.0;

/// 应用错误。
#[derive(Debug)]
pub enum AppError {
    /// 窗口或事件循环初始化失败。
    Window(String),
    /// GPU / surface 初始化失败。
    Gpu(String),
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AppError::Window(message) => write!(f, "window error: {message}"),
            AppError::Gpu(message) => write!(f, "gpu error: {message}"),
        }
    }
}

impl std::error::Error for AppError {}

type Notify = Arc<dyn Fn(BackgroundEvent) -> bool + Send + Sync>;

enum BackgroundEvent {
    PageLoaded {
        epoch: u64,
        result: Result<(String, String), String>,
    },
    FaviconReady {
        epoch: u64,
        url: String,
        image: Option<Arc<lavacat_paint::Image>>,
    },
    Runner(Box<Notice>),
    FrameReady,
}
/// 启动浏览器窗口。阻塞直至窗口关闭。
///
/// # Errors
///
/// 事件循环或 GPU 初始化失败时返回 [`AppError`]。
pub fn run() -> Result<(), AppError> {
    let event_loop = EventLoop::<BackgroundEvent>::with_user_event()
        .build()
        .map_err(|error| AppError::Window(error.to_string()))?;
    let proxy = event_loop.create_proxy();
    let mut app = BrowserApp::new(
        Arc::new(move |event| proxy.send_event(event).is_ok()),
        local_access(),
    )?;
    event_loop
        .run_app(&mut app)
        .map_err(|error| AppError::Window(error.to_string()))
}

/// wgpu 资源集合（surface + blit 管线）。
struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    surface_format: wgpu::TextureFormat,
    bind_group_layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    texture: Option<(wgpu::Texture, [u32; 2])>,
    /// 行对齐 staging 缓冲（M6）：键 (宽, 高, padded 步幅) 命中时复用
    /// 分配，不每帧重建。
    staging_cache: Option<((u32, u32, u32), Vec<u8>)>,
}

/// 容器滚动条拖拽状态（K6）：目标容器 + 该容器自己的滚动条状态机实例
/// （抓取偏移存于其中）——与视口滚动条状态完全隔离，拖容器滚动条不触碰
/// 视口滚动量；几何每次事件按当前布局重取。
struct ContainerDrag {
    node: u64,
    scrollbar: Scrollbar,
}

struct Area {
    node: u64,
    padding_box: lavacat_paint::Rect,
    scroll: f32,
    max_scroll: f32,
}

/// Browser-owned, per-tab state. Inactive documents live in BackgroundPool.
struct Tab {
    id: u64,
    history: History,
    base: String,
    scroll: f32,
}
impl Tab {
    fn blank(id: u64) -> Self {
        Self {
            id,
            history: History::new("about:blank"),
            base: "about:blank".into(),
            scroll: 0.,
        }
    }
}

#[derive(Clone, Copy)]
struct Activation {
    to: u64,
    create: bool,
    close: bool,
}

struct BrowserApp {
    proxy: Notify,
    window: Option<Arc<Window>>,
    gpu: Option<Gpu>,
    worker: Option<Worker>,
    renderer: Option<Arc<RenderThread>>,
    access: LocalAccess,
    fetcher: Arc<dyn NetworkFetcher>,
    credentials: Credentials,
    media: MediaHost,
    recovery_reload: Option<Instant>,
    media_due: Option<Instant>,
    timer: Option<Instant>,
    probe: Option<Instant>,
    busy: bool,
    pending: Option<Action>,
    tasks: Tasks,
    epoch: u64,
    frame: Option<LayoutFrame>,
    metrics: Metrics,
    panel: bool,
    failure: Option<String>,
    favicons: crate::resources::FaviconOrchestrator,
    favicon_busy: bool,
    pending_favicon: Option<String>,
    shaper: lavacat_text::ParleyTextShaper,
    bar: AddressBar,
    tab: Tab,
    inactive: VecDeque<Tab>,
    next_tab: u64,
    activating: Option<Activation>,
    scrollbar: Scrollbar,
    container_hover: Option<u64>,
    container_drag: Option<ContainerDrag>,
    modifiers: Modifiers,
    pressed: bool,
    content_height: f32,
    cursor: (f32, f32),
    hover: Cursor,
    page_generation: u64,
    render_epoch: u64,
    /// 最近一次 Resized 的物理尺寸（去重：Windows 对无响应窗口的 ghost
    /// 恢复会重发同尺寸 WM_SIZE，逐事件全管线会把长帧变成重排循环）。
    last_resize: Option<(u32, u32)>,
    /// 渲染结果通道（异步呈现）：渲染线程完成后经 [`BackgroundEvent::FrameReady`]
    /// 唤醒主线程收取。
    render_results: Option<std::sync::mpsc::Receiver<Result<Pixmap, RenderError>>>,
    /// 渲染结果的发送端（每次请求随作业发一份克隆给渲染线程）。
    render_reply: Option<std::sync::mpsc::Sender<Result<Pixmap, RenderError>>>,
    /// 是否有一份渲染作业在途（期间到来的重绘请求只置脏，出结果后补一帧）。
    render_in_flight: bool,
    /// 在途期间有交互请求了新帧：出结果并上屏后再排一帧取最新状态。
    frame_dirty: bool,
}

// Keep the networking policy independent of a page's OS sandbox.
// Only a directly selected loopback fixture may receive dev traffic.
fn local_access() -> LocalAccess {
    #[cfg(all(debug_assertions, lavacat_dev_profile))]
    if let Some(setting) = std::env::var_os("LAVACAT_ACCEPTANCE_ORIGIN") {
        if let Some(access) = setting.to_str().and_then(|s| LocalAccess::only(s).ok()) {
            eprintln!("LavaCat: network limited to the local acceptance origin");
            return access;
        }
        eprintln!("LavaCat: invalid acceptance origin, network disabled");
    }
    LocalAccess::default()
}

impl BrowserApp {
    fn new(proxy: Notify, access: LocalAccess) -> Result<Self, AppError> {
        let fetcher: Arc<dyn NetworkFetcher> = Arc::new(CachedFetcher::new(
            ReqwestFetcher::local(Duration::from_secs(30), access)
                .map_err(|_| AppError::Window("network initialization failed".into()))?,
        ));
        Ok(Self {
            access,
            proxy,
            window: None,
            gpu: None,
            worker: None,
            renderer: None,
            credentials: Credentials::default(),
            media: MediaHost::new(fetcher.clone()),
            fetcher,
            recovery_reload: None,
            media_due: None,
            timer: None,
            probe: None,
            busy: false,
            pending: None,
            tasks: Tasks::default(),
            epoch: 0,
            frame: None,
            metrics: Metrics::default(),
            panel: false,
            failure: None,
            favicons: crate::resources::FaviconOrchestrator::new(),
            favicon_busy: false,
            pending_favicon: None,
            shaper: lavacat_text::ParleyTextShaper::new(),
            bar: AddressBar::new("about:blank"),
            tab: Tab::blank(1),
            inactive: VecDeque::new(),
            next_tab: 2,
            activating: None,
            scrollbar: Scrollbar::new(),
            container_hover: None,
            container_drag: None,
            modifiers: Modifiers::default(),
            pressed: false,
            content_height: 0.,
            cursor: (0., 0.),
            hover: Cursor::Default,
            page_generation: 0,
            render_epoch: 0,
            last_resize: None,
            render_results: None,
            render_reply: None,
            render_in_flight: false,
            frame_dirty: false,
        })
    }
    /// 窗口创建后的初始化：GPU、渲染线程、默认页。
    fn initialize(&mut self, window: Arc<Window>) {
        // 窗口句柄必须先存下来：redraw / resize / 事件处理都依赖它，
        // 缺失会让 redraw 直接 return，窗口永远停在未呈现的空白 surface。
        self.window = Some(window.clone());
        let gpu = match Gpu::new(window.clone()) {
            Ok(gpu) => gpu,
            Err(message) => {
                eprintln!("gpu init failed: {message}");
                return;
            }
        };
        self.gpu = Some(gpu);
        // 渲染结果经通道回主线程，线程完成时以事件代理唤醒事件循环
        //（异步呈现，巨页帧不阻塞主线程）
        let (render_reply, render_receiver) = std::sync::mpsc::channel();
        self.render_results = Some(render_receiver);
        self.render_reply = Some(render_reply);
        let proxy = self.proxy.clone();

        let renderer = Arc::new(RenderThread::spawn(
            Arc::new(lavacat_paint::VelloCpuRasterizer::new()),
            Arc::new(move || {
                proxy(BackgroundEvent::FrameReady);
            }),
        ));
        self.renderer = Some(renderer.clone());
        let proxy = self.proxy.clone();
        let worker = std::env::current_exe().and_then(|mut path| {
            path.pop();
            let broker = self.resource_broker()?;
            Worker::spawn_with_broker(path, renderer, broker, move |notice| {
                proxy(BackgroundEvent::Runner(Box::new(notice)))
            })
        });
        match worker {
            Ok(worker) => self.worker = Some(worker),
            Err(err) => {
                self.fail(format!("Cannot start controller: {err}"));
                return;
            }
        }
        #[cfg(windows)]
        let handle = {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            match window.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(handle)) => handle.hwnd.get(),
                _ => 0,
            }
        };
        #[cfg(not(windows))]
        let handle = 0;
        self.credentials = Credentials::new(handle);
        self.load("about:blank");
    }

    fn receive(&mut self, event: BackgroundEvent) {
        match event {
            BackgroundEvent::PageLoaded { epoch, result } if epoch == self.epoch => {
                self.page_loaded(result)
            }
            BackgroundEvent::FaviconReady { epoch, url, image } => {
                self.favicon_busy = false;
                if epoch == self.epoch
                    && let Some(image) = image
                {
                    self.favicons.store(&url, image.clone());
                    self.bar.set_favicon(Some(image));
                    self.repaint();
                }
                if let Some(url) = self.pending_favicon.take() {
                    self.favicon(url);
                }
            }
            BackgroundEvent::Runner(notice) => self.notice(*notice),
            BackgroundEvent::FrameReady => self.present_finished_frames(),
            _ => {}
        }
    }

    fn repaint(&self) {
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }
    fn viewport(&self) -> [f32; 2] {
        self.window.as_ref().map_or([800., 600.], |w| {
            let size = w.inner_size();
            [
                (size.width as f32).max(1.),
                (size.height as f32 - BAR_HEIGHT).max(1.),
            ]
        })
    }
    /// 当前视口与内容对应的滚动几何；窗口未创建时为 `None`。
    fn geometry(&self) -> Option<ScrollGeometry> {
        let window = self.window.as_ref()?;
        let size = window.inner_size();
        Some(ScrollGeometry {
            viewport_width: size.width as f32,
            viewport_height: size.height as f32,
            content_height: self.content_height,
            bar_height: BAR_HEIGHT,
        })
    }

    /// 直接设置滚动量并请求重绘。
    fn set_scroll(&mut self, scroll: f32) {
        self.tab.scroll = scroll;
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn set_container_scroll(&mut self, node: u64, offset: f32) {
        self.tasks.push(Input::ScrollContainer(node, offset));
    }

    // Both drawing and hit testing use this same window-space translation.
    fn container_scroll_areas(&self) -> Vec<Area> {
        let Some(frame) = &self.frame else {
            return Vec::new();
        };
        frame
            .scroll_areas()
            .map(|(node, mut padding_box, scroll, max_scroll)| {
                padding_box.y += BAR_HEIGHT - self.tab.scroll;
                Area {
                    node,
                    padding_box,
                    scroll,
                    max_scroll,
                }
            })
            .collect()
    }
    /// 光标下的容器滚动条（K6）：返回容器节点；内层优先，无命中为 `None`。
    fn container_scrollbar_at(&self, x: f32, y: f32) -> Option<u64> {
        let areas = self.container_scroll_areas();
        for area in areas.iter().rev() {
            let geometry = ScrollGeometry::for_container(
                area.padding_box.width,
                area.padding_box.height,
                area.max_scroll,
            );
            let hit = Scrollbar::new().hit(
                &geometry,
                area.scroll,
                x - area.padding_box.x,
                y - area.padding_box.y,
            );
            if hit != ScrollbarHit::None {
                return Some(area.node);
            }
        }
        None
    }
    /// 滚动 `delta` px（正值向下看更多内容），并按当前视口 clamp。
    fn scroll_by(&mut self, delta: f32) {
        let Some(geometry) = self.geometry() else {
            return;
        };
        let target = scrollbar::clamp_scroll(self.tab.scroll + delta, geometry.max_scroll());
        self.set_scroll(target);
    }

    fn update_cursor_icon(&self) {
        if self.scrollbar.is_dragging() {
            return;
        }
        let Some(window) = &self.window else {
            return;
        };
        let (x, y) = self.cursor;
        let input = ui::input_rect(window.inner_size().width as f32);
        let icon = if self.credentials.prompt().is_some()
            || self.container_hover.is_some()
            || self.scrollbar.is_hovered()
        {
            CursorIcon::Default
        } else if y <= BAR_HEIGHT {
            if x >= input.x && x <= input.x + input.width {
                CursorIcon::Text
            } else {
                CursorIcon::Default
            }
        } else {
            match self.hover {
                Cursor::Text => CursorIcon::Text,
                Cursor::Link => CursorIcon::Pointer,
                Cursor::Default => CursorIcon::Default,
            }
        };
        window.set_cursor(icon);
    }
    /// 页面区域左键按下：视口滚动条优先，其次容器滚动条（K6，内层优先；
    /// 拖拽/翻页都只作用于容器，不触碰视口滚动），最后开始选择手势
    /// （点击链接在释放且未拖动时导航）。
    fn press_page(&mut self, x: f32, y: f32) {
        if let Some(geometry) = self.geometry()
            && self.scrollbar.hit(&geometry, self.tab.scroll, x, y) != ScrollbarHit::None
        {
            self.container_drag = None;
            if let Some(scroll) = self.scrollbar.on_press(&geometry, self.tab.scroll, x, y) {
                self.set_scroll(scrollbar::clamp_scroll(scroll, geometry.max_scroll()));
            }
            return;
        }
        // 容器滚动条（K6）：绘制次序外层先、内层后（内层在上），命中同序

        let areas = self.container_scroll_areas();
        for area in areas.iter().rev() {
            let geometry = ScrollGeometry::for_container(
                area.padding_box.width,
                area.padding_box.height,
                area.max_scroll,
            );
            let local = (x - area.padding_box.x, y - area.padding_box.y);
            if Scrollbar::new().hit(&geometry, area.scroll, local.0, local.1) == ScrollbarHit::None
            {
                continue;
            }

            let mut scrollbar = Scrollbar::new();
            if let Some(scroll) = scrollbar.on_press(&geometry, area.scroll, local.0, local.1) {
                // 轨道点击翻页：作用于容器，不影响视口滚动
                self.set_container_scroll(
                    area.node,
                    scrollbar::clamp_scroll(scroll, area.max_scroll),
                );
            } else if scrollbar.is_dragging() {
                // thumb 拖拽开始：抓取偏移已记录，进入容器拖拽态
                self.container_drag = Some(ContainerDrag {
                    node: area.node,
                    scrollbar,
                });
            }
            return;
        }
        if self.frame.is_some() {
            self.pressed = true;
            self.tasks
                .push(Input::Pointer(PointerPhase::Down, self.pointer()));
        }
    }
    fn navigate(&mut self, url: &str) {
        let url = crate::resources::normalize_address_bar_input(url);
        self.tab.history.push(url.clone());
        self.sync_history_flags();
        self.load(&url);
    }

    /// 后退/前进（历史栈搬运后按目标 URL 加载，不再入栈）。
    fn go_back(&mut self) {
        if let Some(url) = self.tab.history.go_back() {
            self.sync_history_flags();
            self.load(&url);
        }
    }

    fn go_forward(&mut self) {
        if let Some(url) = self.tab.history.go_forward() {
            self.sync_history_flags();
            self.load(&url);
        }
    }

    /// 刷新：重载当前条目，不产生新历史。
    fn reload(&mut self) {
        let url = self.tab.history.current().to_owned();
        self.load(&url);
    }

    /// 把历史栈可用性同步到工具带按钮。
    fn sync_history_flags(&mut self) {
        self.bar
            .set_history(self.tab.history.can_back(), self.tab.history.can_forward());
    }

    fn redraw(&mut self) {
        if self.render_in_flight {
            self.frame_dirty = true;
            return;
        }
        let Some(window) = &self.window else {
            return;
        };
        let size = window.inner_size();
        let viewport = Size {
            width: size.width,
            height: size.height,
        };
        if viewport.width == 0 || viewport.height == 0 {
            return;
        }
        let (width, height) = (viewport.width as f32, viewport.height as f32);

        // 滚动几何与滚动条状态先取好：下面 `&mut self.gpu` 的可变借用期间
        // 不能再调用 `&self` 方法
        let geometry = ScrollGeometry {
            viewport_width: width,
            viewport_height: height,
            content_height: self.content_height,
            bar_height: BAR_HEIGHT,
        };
        let scrollbar_hot = self.scrollbar.is_hovered() || self.scrollbar.is_dragging();
        let thumb = geometry.thumb(self.tab.scroll);
        let track = geometry.track();

        let mut scene = Scene::default();
        if self.frame.is_none() {
            scene.commands.push(lavacat_paint::Command::FillRect {
                rect: lavacat_paint::Rect {
                    x: 0.0,
                    y: 0.0,
                    width,
                    height,
                },
                color: lavacat_paint::Color::opaque(0xff, 0xff, 0xff),
            });
        }
        // 容器滚动条（K6）：每个可滚容器在其 padding box 右缘画轨道 +
        // thumb（先于视口滚动条绘制——视口条压最上层，与命中次序一致）。
        // 悬停/拖拽加深与视口条同款配色。
        let areas = self.container_scroll_areas();
        for area in &areas {
            let geometry = ScrollGeometry::for_container(
                area.padding_box.width,
                area.padding_box.height,
                area.max_scroll,
            );
            let (Some(track), Some(thumb)) = (geometry.track(), geometry.thumb(area.scroll)) else {
                continue;
            };
            let dragging = self
                .container_drag
                .as_ref()
                .is_some_and(|drag| drag.node == area.node);
            let hot = dragging || self.container_hover == Some(area.node);
            let to_scene = |rect: lavacat_paint::Rect| lavacat_paint::Rect {
                x: rect.x + area.padding_box.x,
                y: rect.y + area.padding_box.y,
                width: rect.width,
                height: rect.height,
            };
            scene.commands.push(lavacat_paint::Command::FillRect {
                rect: to_scene(track),
                color: lavacat_paint::Color::opaque(0xe2, 0xe2, 0xe2),
            });
            let thumb_color = if dragging {
                lavacat_paint::Color::opaque(0x8a, 0x8a, 0x8a)
            } else if hot {
                lavacat_paint::Color::opaque(0x9e, 0x9e, 0x9e)
            } else {
                lavacat_paint::Color::opaque(0xb4, 0xb4, 0xb4)
            };
            scene.commands.push(lavacat_paint::Command::FillRect {
                rect: to_scene(thumb),
                color: thumb_color,
            });
        }
        // 滚动条：轨道 + thumb，可拖拽（悬停/拖拽时加深）
        if let (Some(track), Some(thumb)) = (track, thumb) {
            scene.commands.push(lavacat_paint::Command::FillRect {
                rect: track,
                color: lavacat_paint::Color::opaque(0xe2, 0xe2, 0xe2),
            });
            let thumb_color = if self.scrollbar.is_dragging() {
                lavacat_paint::Color::opaque(0x8a, 0x8a, 0x8a)
            } else if scrollbar_hot {
                lavacat_paint::Color::opaque(0x9e, 0x9e, 0x9e)
            } else {
                lavacat_paint::Color::opaque(0xb4, 0xb4, 0xb4)
            };
            scene.commands.push(lavacat_paint::Command::FillRect {
                rect: thumb,
                color: thumb_color,
            });
        }
        self.bar.draw(&self.shaper, &mut scene, width);

        if self.panel || self.failure.is_some() {
            self.draw_panel(&mut scene, width, height);
        }
        if let Some(prompt) = self.credentials.prompt() {
            prompt.draw(&self.shaper, &mut scene, width, height);
        }
        let Some(gpu) = &mut self.gpu else {
            return;
        };
        let Some(renderer) = &self.renderer else {
            return;
        };
        let Some(reply) = self.render_reply.as_ref() else {
            return;
        };
        self.render_in_flight = true;

        self.render_epoch = self.epoch;
        let failed = if let Some(layout) = &self.frame {
            let frame = SharedFrame {
                layout: layout.clone(),
                generation: self.page_generation,
                origin_y: BAR_HEIGHT - self.tab.scroll,
                viewport_y: BAR_HEIGHT,
                video: self.media.pictures(),
                overlay: scene,
            };
            renderer
                .request_shared(frame, viewport, reply.clone())
                .is_err()
        } else {
            renderer.request(scene, viewport, reply.clone()).is_err()
        };
        if failed {
            // 渲染线程已终止：就地降级为灰屏，不留在途状态
            self.render_in_flight = false;
            eprintln!("render thread terminated");
            gpu.clear(window, [0.6, 0.6, 0.6, 1.0]);
        }
    }

    /// 收取渲染线程完成的光栅结果并上屏（[`BackgroundEvent::FrameReady`]）。
    ///
    /// 通道内可能积压多份结果（快速交互连发）：逐份排空、只上屏最后一份
    /// ——中间帧的画面立即被更新的覆盖，present 只发生一次。
    fn present_finished_frames(&mut self) {
        let Some(results) = &self.render_results else {
            return;
        };
        let mut latest: Option<Result<Pixmap, RenderError>> = None;
        while let Ok(result) = results.try_recv() {
            latest = Some(result);
        }
        let Some(result) = latest else {
            return;
        };

        self.render_in_flight = false;
        if self.render_epoch != self.epoch {
            self.frame_dirty = false;
            self.repaint();
            return;
        }
        let Some(window) = &self.window else {
            return;
        };
        let Some(gpu) = &mut self.gpu else {
            return;
        };
        match result {
            Ok(pixmap) => gpu.present(&pixmap, window),
            Err(error) => {
                // 渲染失败不拖垮主进程：清屏为灰色并上报
                eprintln!("render failed: {error}");
                gpu.clear(window, [0.6, 0.6, 0.6, 1.0]);
            }
        }
        if self.frame_dirty {
            self.frame_dirty = false;
            window.request_redraw();
        }
    }
}

impl ApplicationHandler<BackgroundEvent> for BrowserApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attributes = Window::default_attributes()
            .with_title("LavaCat")
            .with_inner_size(winit::dpi::LogicalSize::new(1000.0, 640.0));
        let window = match event_loop.create_window(attributes) {
            Ok(window) => Arc::new(window),
            Err(error) => {
                eprintln!("window creation failed: {error}");
                event_loop.exit();
                return;
            }
        };
        self.initialize(window);
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: BackgroundEvent) {
        self.receive(event);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let next = self.drive(Instant::now());
        event_loop.set_control_flow(next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }

    fn memory_warning(&mut self, _event_loop: &ActiveEventLoop) {
        if self.pending.is_none() && self.activating.is_none() && !self.inactive.is_empty() {
            self.pending = Some(Action::ReleaseBackground);
        }
    }
    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::Resized(size) => {
                // 同尺寸去重：长帧阻塞后 Windows 的 ghost 恢复会重发同尺寸
                // WM_SIZE；不滤掉就变成「帧 → 重排 → 帧」的无限循环
                if self.last_resize == Some((size.width, size.height)) {
                    return;
                }
                self.last_resize = Some((size.width, size.height));
                if let Some(gpu) = &mut self.gpu {
                    gpu.resize(size.width, size.height);
                }

                if self.frame.is_some() {
                    self.tasks.push(Input::Resize(self.viewport()));
                }
                self.repaint();
            }
            WindowEvent::RedrawRequested => self.redraw(),
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::ModifiersChanged(modifiers) => {
                let state = modifiers.state();
                self.modifiers = Modifiers {
                    ctrl: state.control_key(),
                    shift: state.shift_key(),
                    alt: state.alt_key(),
                    meta: state.super_key(),
                };
            }
            WindowEvent::Focused(false) => {
                self.modifiers = Modifiers::default();
                self.cancel_gesture();
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = (position.x as f32, position.y as f32);
                if self.credentials.prompt().is_some() || self.activating.is_some() {
                    return;
                }
                // 拖拽中：thumb 跟随光标移动
                if self.scrollbar.is_dragging()
                    && let Some(geometry) = self.geometry()
                    && let Some(scroll) =
                        self.scrollbar
                            .on_drag(&geometry, self.cursor.0, self.cursor.1)
                {
                    self.set_scroll(scrollbar::clamp_scroll(scroll, geometry.max_scroll()));
                }
                // 容器滚动条拖拽中（K6）：thumb 跟随光标（容器 padding box
                // 局部系），只改容器偏移，不影响视口滚动
                if let Some(drag_node) = self.container_drag.as_ref().map(|drag| drag.node) {
                    let areas = self.container_scroll_areas();
                    if let Some(area) = areas.iter().find(|area| area.node == drag_node) {
                        let geometry = ScrollGeometry::for_container(
                            area.padding_box.width,
                            area.padding_box.height,
                            area.max_scroll,
                        );
                        let local_y = self.cursor.1 - area.padding_box.y;
                        let drag = self.container_drag.as_mut().expect("checked above");
                        if let Some(scroll) =
                            drag.scrollbar.on_drag(&geometry, self.cursor.0, local_y)
                        {
                            self.set_container_scroll(
                                drag_node,
                                scrollbar::clamp_scroll(scroll, area.max_scroll),
                            );
                        }
                    } else {
                        // 布局变化使容器消失：结束拖拽（状态卫生）
                        self.container_drag = None;
                    }
                }

                if self.frame.is_some()
                    && self.cursor.1 > BAR_HEIGHT
                    && self.container_drag.is_none()
                    && !self.scrollbar.is_dragging()
                {
                    self.tasks
                        .push(Input::Pointer(PointerPhase::Move, self.pointer()));
                }
                // 容器滚动条悬停（K6）：配色反馈，变化时重绘一帧；拖拽期间
                // 光标被捕获，不更新（与视口滚动条悬停语义一致）
                if self.container_drag.is_none() && !self.scrollbar.is_dragging() {
                    let hover = self.container_scrollbar_at(self.cursor.0, self.cursor.1);
                    if hover != self.container_hover {
                        self.container_hover = hover;
                        if let Some(window) = &self.window {
                            window.request_redraw();
                        }
                    }
                }
                // 悬停态变化只影响滚动条配色，需要一帧重绘
                if let Some(geometry) = self.geometry()
                    && self.scrollbar.on_hover(
                        &geometry,
                        self.tab.scroll,
                        self.cursor.0,
                        self.cursor.1,
                    )
                    && let Some(window) = &self.window
                {
                    window.request_redraw();
                }
                self.update_cursor_icon();
            }

            _ if self.activating.is_some() => {}
            _ if self.credentials.prompt().is_some() => self.modal_input(event),
            WindowEvent::MouseWheel { delta, .. }
                if self.frame.is_some() && self.cursor.1 > BAR_HEIGHT =>
            {
                let (delta, lines, pixels) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => {
                        ([-f64::from(x), -f64::from(y)], true, -y * WHEEL_LINE_PX)
                    }
                    MouseScrollDelta::PixelDelta(p) => ([-p.x, -p.y], false, -p.y as f32),
                };
                self.tasks.push(Input::Wheel {
                    at: self.pointer(),
                    delta,
                    lines,
                    pixels,
                });
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                let (x, y) = self.cursor;
                let action = self.bar.handle(UiEvent::Click { x, y });
                match action.command {
                    Some(BarCommand::Back) => self.go_back(),
                    Some(BarCommand::Forward) => self.go_forward(),
                    Some(BarCommand::Reload) => self.reload(),
                    None => {
                        if let Some(url) = action.navigate {
                            self.navigate(&url);
                        } else if y > BAR_HEIGHT {
                            self.press_page(x, y);
                        }
                    }
                }
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                self.scrollbar.on_release();
                self.container_drag = None;

                if std::mem::take(&mut self.pressed) {
                    self.tasks
                        .push(Input::Pointer(PointerPhase::Up, self.pointer()));
                }
                self.repaint();
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => self.key(event_loop, event),
            _ => {}
        }
    }
}

/// Pixmap 是已编码的 sRGB RGBA8。只有写入 sRGB surface 时，纹理读取
/// 才要先解码到线性值，抵消渲染目标的自动编码（WebGPU §Texture Formats）。
/// RGBA / BGRA 的字节排列由附件格式处理，片元输出始终按 RGBA 传递。
fn page_texture_format(surface: wgpu::TextureFormat) -> wgpu::TextureFormat {
    if surface.is_srgb() {
        wgpu::TextureFormat::Rgba8UnormSrgb
    } else {
        wgpu::TextureFormat::Rgba8Unorm
    }
}

impl Gpu {
    /// 初始化 wgpu 资源并配置 surface。
    fn new(window: Arc<Window>) -> Result<Self, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance
            .create_surface(window.clone())
            .map_err(|error| error.to_string())?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::default(),
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
        }))
        .map_err(|error| error.to_string())?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("lavacat-device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            memory_hints: wgpu::MemoryHints::default(),
            trace: wgpu::Trace::Off,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
        }))
        .map_err(|error| error.to_string())?;

        let capabilities = surface.get_capabilities(&adapter);
        // 优先直接传递像素值，否则使用平台首选的 surface 格式。
        let surface_format = if capabilities
            .formats
            .contains(&wgpu::TextureFormat::Rgba8Unorm)
        {
            wgpu::TextureFormat::Rgba8Unorm
        } else {
            capabilities.formats[0]
        };
        let size = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: surface_format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("lavacat-blit"),
            source: wgpu::ShaderSource::Wgsl(blit_shader().into()),
        });
        let bind_group_layout = blit_bind_group_layout(&device);
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("lavacat-blit-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("lavacat-blit-pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        Ok(Self {
            device,
            queue,
            surface,
            surface_format,
            bind_group_layout,
            pipeline,
            texture: None,
            staging_cache: None,
        })
    }

    /// 视口尺寸变化：重配 surface 并丢弃纹理。
    fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: self.surface_format,
            width,
            height,
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        self.surface.configure(&self.device, &config);
        self.texture = None;
    }

    /// 上传 Pixmap 并 blit 到 surface。
    fn present(&mut self, pixmap: &Pixmap, _window: &Window) {
        let [width, height] = [pixmap.size.width, pixmap.size.height];
        if width == 0 || height == 0 {
            return;
        }
        // 尺寸变化时重建纹理
        let texture = match &self.texture {
            Some((texture, size)) if *size == [width, height] => texture.clone(),
            _ => {
                let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("lavacat-page"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: page_texture_format(self.surface_format),
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                let texture_clone = texture.clone();
                self.texture = Some((texture, [width, height]));
                texture_clone
            }
        };
        // WebGPU 要求 bytes_per_row 为 256 的倍数。Pixmap 是紧凑行优先
        // （4 * width），宽度非 64 的倍数时（如 800 → 3200）不满足对齐，
        // write_texture 会校验失败并 panic 主进程。故先把行尾padding 到
        // 256 的倍数再上传。
        let unpadded = 4 * width;
        let padded = unpadded.div_ceil(256) * 256;
        if padded == unpadded {
            self.upload_aligned(&texture, &pixmap.data, unpadded, width, height);
        } else {
            // staging 缓冲按 (宽, 高, 步幅) 复用（M6）：take → 填充 → 上传
            // → 还回，避免每帧重新分配整屏对齐缓冲
            let key = (width, height, padded);
            let mut staging = match self.staging_cache.take() {
                Some((cached_key, buffer)) if cached_key == key => buffer,
                _ => Vec::new(),
            };
            pad_rows_into(&mut staging, &pixmap.data, width, height, padded);
            self.upload_aligned(&texture, &staging, padded, width, height);
            self.staging_cache = Some((key, staging));
        }

        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = self
            .device
            .create_sampler(&wgpu::SamplerDescriptor::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lavacat-blit-bind"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });

        // get_current_texture 返回枚举：成功/亚优取帧，其余跳帧
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            status @ (wgpu::CurrentSurfaceTexture::Timeout
            | wgpu::CurrentSurfaceTexture::Occluded
            | wgpu::CurrentSurfaceTexture::Outdated) => {
                eprintln!("surface skipped: {status:?}");
                return;
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                eprintln!("surface acquire validation error");
                return;
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                eprintln!("surface lost");
                return;
            }
        };
        let frame_view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("lavacat-frame"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("lavacat-present"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &frame_view,
                    resolve_target: None,
                    ops: wgpu::Operations::default(),
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([encoder.finish()]);
        frame.present();
    }

    /// 按给定的行跨度把像素上传到纹理。
    ///
    /// `bytes_per_row` 必须是 256 的倍数（WebGPU 硬要求），调用方负责
    /// padding。见 [`pad_rows`]。
    fn upload_aligned(
        &self,
        texture: &wgpu::Texture,
        data: &[u8],
        bytes_per_row: u32,
        width: u32,
        height: u32,
    ) {
        self.queue.write_texture(
            texture.as_image_copy(),
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }

    /// 渲染失败时的兜底清屏。
    fn clear(&mut self, _window: &Window, color: [f64; 4]) {
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            _ => return,
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("lavacat-clear"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: color[0],
                            g: color[1],
                            b: color[2],
                            a: color[3],
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }
        self.queue.submit([encoder.finish()]);
        frame.present();
    }
}

/// 把紧凑行优先的像素数据按行padding 到 256 字节对齐（M6 起仅测试用，
/// 生产路径走 [`pad_rows_into`] + staging 缓冲复用）。
///
/// WebGPU 的 `write_texture` 要求 `bytes_per_row` 为 256 的倍数，而 Pixmap
/// 的行跨度是 `4 * width`。本函数为每行尾部补零，使行跨度变为
/// `padded`。padding 字节的内容无关紧要（着色器只读实际宽度内的像素），
/// 但必须是**每行独立补齐**而非只在末尾补一次。
#[cfg(test)]
fn pad_rows(data: &[u8], width: u32, height: u32, padded: u32) -> Vec<u8> {
    let mut out = Vec::new();
    pad_rows_into(&mut out, data, width, height, padded);
    out
}

/// [`pad_rows`] 的写入变体（M6）：复用调用方缓冲的容量——staging 缓冲
/// 按 (宽, 高, 步幅) 缓存后每帧只重填内容，不再整屏重新分配。
fn pad_rows_into(out: &mut Vec<u8>, data: &[u8], width: u32, height: u32, padded: u32) {
    let unpadded = 4 * width;
    out.clear();
    out.reserve(padded as usize * height as usize);
    for y in 0..height as usize {
        let start = y * unpadded as usize;
        let end = start + unpadded as usize;
        // 数据不足时补零而非 panic：Pixmap 契约保证长度，但越界不该崩主进程
        if start < data.len() {
            let available = (end - start).min(data.len() - start);
            out.extend_from_slice(&data[start..start + available]);
            out.resize(out.len() + (unpadded as usize - available), 0);
        } else {
            out.resize(out.len() + unpadded as usize, 0);
        }
        // 行尾补到 256 对齐
        out.resize(y * padded as usize + padded as usize, 0);
    }
}

/// HTML 实体转义（`&` `<` `>` `"` `'`）。
///
/// 错误页把不可信文本（URL、错误类别）拼进 HTML：不转义的话，形如
/// `<img src=//evil.test/1>` 的 URL 会被解析成标记，触发对第三方地址的
/// 子资源请求并泄露用户正在访问的 URL。
fn escape_html(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// 加载失败的错误页 HTML：URL 与错误文本均经转义。
fn error_page_html(url: &str, error: &str) -> String {
    format!(
        "<body style=\"font-family: sans-serif; padding: 24px\">\
         <h1 style=\"color: #c5221f\">无法加载此页</h1>\
         <p>{}</p>\
         <p style=\"color: #5f6368\">{}</p></body>",
        escape_html(url),
        escape_html(error),
    )
}

fn blit_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("lavacat-blit-bgl"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::NonFiltering),
                count: None,
            },
        ],
    })
}

/// 全屏三角形顶点（NDC）。
///
/// 必须是**大**三角形：斜边要越过 `(1.0, 1.0)`，整体包住 NDC 方形
/// `[-1, 1]²`。用刚好等于方形的三角形会切掉对角，屏幕上表现为一块斜切的
/// 未绘制区域（该区域保留上次内容或呈黑色）。
const FULLSCREEN_TRIANGLE: [[f32; 2]; 3] = [[-1.0, -1.0], [3.0, -1.0], [-1.0, 3.0]];

/// blit 着色器源码。
///
/// 顶点位置由 [`FULLSCREEN_TRIANGLE`] 生成，避免手写坐标时把大三角形
/// 缩成小三角形。片元用 `textureLoad` 像素直读（1:1，不采样），坐标按
/// 纹理尺寸 clamp，越界时取边缘像素而不是返回未定义值。
fn blit_shader() -> String {
    let [a, b, c] = FULLSCREEN_TRIANGLE;
    format!(
        "
@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {{
    var positions = array<vec2<f32>, 3>(
        vec2<f32>({}, {}),
        vec2<f32>({}, {}),
        vec2<f32>({}, {}),
    );
    return vec4<f32>(positions[index], 0.0, 1.0);
}}

@group(0) @binding(0) var page_texture: texture_2d<f32>;
@group(0) @binding(1) var page_sampler: sampler;

@fragment
fn fs_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {{
    let dims = vec2<i32>(textureDimensions(page_texture, 0));
    let coords = clamp(vec2<i32>(position.xy), vec2<i32>(0), dims - vec2<i32>(1));
    return textureLoad(page_texture, coords, 0);
}}
",
        a[0], a[1], b[0], b[1], c[0], c[1],
    )
}

#[cfg(test)]
mod tests {
    use super::{FULLSCREEN_TRIANGLE, pad_rows, page_texture_format};

    #[test]
    fn page_upload_matches_surface_transfer_and_keeps_rgba_byte_order() {
        use wgpu::TextureFormat::{Bgra8Unorm, Bgra8UnormSrgb, Rgba8Unorm, Rgba8UnormSrgb};
        for surface in [Rgba8Unorm, Bgra8Unorm] {
            assert_eq!(page_texture_format(surface), Rgba8Unorm);
        }
        for surface in [Rgba8UnormSrgb, Bgra8UnormSrgb] {
            assert_eq!(page_texture_format(surface), Rgba8UnormSrgb);
        }
    }

    /// 点是否在三角形内（叉积符号一致法）。
    fn in_triangle(points: [[f32; 2]; 3], p: [f32; 2]) -> bool {
        let sign = |a: [f32; 2], b: [f32; 2]| {
            (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
        };
        let [p0, p1, p2] = points;
        let (d0, d1, d2) = (sign(p0, p1), sign(p1, p2), sign(p2, p0));
        let has_neg = d0 < 0.0 || d1 < 0.0 || d2 < 0.0;
        let has_pos = d0 > 0.0 || d1 > 0.0 || d2 > 0.0;
        !(has_neg && has_pos)
    }

    /// 全屏三角形必须覆盖 NDC 方形的四个角——漏掉任一角就是斜切黑块。
    #[test]
    fn fullscreen_triangle_covers_all_ndc_corners() {
        for corner in [[-1.0, -1.0], [1.0, -1.0], [-1.0, 1.0], [1.0, 1.0]] {
            assert!(
                in_triangle(FULLSCREEN_TRIANGLE, corner),
                "三角形未覆盖 NDC 角{corner:?}，会把该区域漏成未绘制"
            );
        }
    }

    /// 三角形还须覆盖 NDC 中心与各边中点，确保没有撕裂带。
    #[test]
    fn fullscreen_triangle_covers_center_and_edge_midpoints() {
        for point in [[0.0, 0.0], [0.0, -1.0], [0.0, 1.0], [-1.0, 0.0], [1.0, 0.0]] {
            assert!(
                in_triangle(FULLSCREEN_TRIANGLE, point),
                "三角形未覆盖 {point:?}"
            );
        }
    }

    /// 每行 padding 后长度必须是 256 的倍数，且像素内容不变。
    #[test]
    fn pad_rows_aligns_each_row_to_256_bytes() {
        for width in [1u32, 63, 64, 100, 200, 800, 960, 1000, 1366] {
            let height = 3u32;
            let unpadded = 4 * width;
            let padded = unpadded.div_ceil(256) * 256;
            // 关键前提：padded 必须是 256 的倍数（否则修复无意义）
            assert_eq!(
                padded % 256,
                0,
                "width={width} 的 padded 行跨度应为 256倍数"
            );

            // 构造每行首字节递增的像素，便于验证行序不错乱
            let mut data = vec![0u8; (unpadded * height) as usize];
            for y in 0..height as usize {
                for x in 0..width as usize {
                    let i = y * unpadded as usize + x * 4;
                    data[i] = (y * 10) as u8;
                    data[i + 1] = x as u8;
                }
            }

            let padded_data = pad_rows(&data, width, height, padded);
            assert_eq!(
                padded_data.len(),
                (padded * height) as usize,
                "width={width} 的 padding 后总长度"
            );

            // 逐行校验：本行像素必须与原始一致，下一行起点正确
            for y in 0..height as usize {
                let dst = y * padded as usize;
                for x in 0..width as usize {
                    assert_eq!(
                        padded_data[dst + x * 4],
                        (y * 10) as u8,
                        "width={width} 行{y} 列{x} 的 R通道"
                    );
                    assert_eq!(
                        padded_data[dst + x * 4 + 1],
                        x as u8,
                        "width={width} 行{y} 列{x} 的 G 通道"
                    );
                }
                // 行尾padding 应为 0
                if padded > unpadded {
                    assert!(
                        padded_data[dst + unpadded as usize..dst + padded as usize]
                            .iter()
                            .all(|byte| *byte == 0),
                        "width={width} 行{y} 的 padding 应为 0"
                    );
                }
            }
        }
    }

    #[test]
    fn pad_rows_tolerates_short_input() {
        // 数据长度不足：补零而非 panic
        let padded = pad_rows(&[1, 2, 3], 800, 3, 3328);
        assert_eq!(padded.len(), 3328 * 3);
    }
}

#[cfg(test)]
mod error_page_tests {
    use super::{error_page_html, escape_html};
    use lavacat_dom::NodeKind;

    /// 按树序收集文档中的元素局部名。
    fn element_names(document: &lavacat_dom::Document) -> Vec<String> {
        fn walk(
            document: &lavacat_dom::Document,
            node: lavacat_dom::NodeId,
            out: &mut Vec<String>,
        ) {
            for child in document.children(node) {
                if let Some(NodeKind::Element(data)) = document.node(child) {
                    out.push(data.name.clone());
                }
                walk(document, child, out);
            }
        }
        let mut out = Vec::new();
        walk(document, document.root(), &mut out);
        out
    }

    /// 拼接文档全部文本。
    fn text_content(document: &lavacat_dom::Document) -> String {
        fn walk(document: &lavacat_dom::Document, node: lavacat_dom::NodeId, out: &mut String) {
            for child in document.children(node) {
                if let Some(NodeKind::Text(data)) = document.node(child) {
                    out.push_str(data);
                }
                walk(document, child, out);
            }
        }
        let mut out = String::new();
        walk(document, document.root(), &mut out);
        out
    }

    #[test]
    fn escape_html_neutralizes_all_five_entities() {
        assert_eq!(escape_html("a&b<c>\"d'e"), "a&amp;b&lt;c&gt;&quot;d&#39;e");
        // 正常文本不受影响
        assert_eq!(
            escape_html("https://page.test/dir/page.html?q=1"),
            "https://page.test/dir/page.html?q=1"
        );
    }

    #[test]
    fn error_page_rejects_url_markup_injection() {
        // URL 含 <img src=//evil.test/1>：错误页 DOM 中不得出现 img 元素，
        // 不得有对第三方地址的子资源请求
        let url = "http://x.test/<img src=//evil.test/1>";
        let html = error_page_html(url, "HTTP 404");
        let document = lavacat_html::parse_document(&html, lavacat_html::ParseOptions::default());
        let names = element_names(&document);
        assert!(
            !names.iter().any(|name| name == "img"),
            "无 img 元素：{names:?}"
        );
        assert!(
            lavacat_html::collect_image_resources(&document).is_empty(),
            "无第三方子资源请求"
        );
        assert!(
            lavacat_html::collect_style_resources(&document).is_empty(),
            "无第三方样式表请求"
        );
        // 显示文本为字面转义后的 URL
        assert!(
            text_content(&document).contains("<img src=//evil.test/1>"),
            "URL 按字面显示"
        );
    }

    #[test]
    fn error_page_keeps_normal_url_rendering() {
        let html = error_page_html("https://page.test/dir/page.html?q=1&x=2", "请求超时");
        let document = lavacat_html::parse_document(&html, lavacat_html::ParseOptions::default());
        let text = text_content(&document);
        assert!(text.contains("https://page.test/dir/page.html?q=1&x=2"));
        assert!(text.contains("请求超时"));
    }
}
