//! The native DOM event model is the reference for runner input tests.
use super::dom_key_names;
use crate::pipeline::{Page, PendingLifecycle};
use crate::ui::{self, Modifiers};
use lavacat_dom::{DeltaMode, KeyboardEvent, MouseEvent, NodeId, WheelEvent};
/// 派发鼠标事件（mousedown / mouseup / click）到 `target`。
///
/// `client` 为页面视口坐标（UI Events clientX/Y：相对视口，不含滚动偏移）；
/// button 固定主键 0，`buttons` 为按住位掩码（UI Events §5.2.2：按下主键
/// 为 1，释放后为 0）。bubbles=true、cancelable=true。返回「未取消」：
/// false = 已被 [`prevent_default`](lavacat_dom::Event::prevent_default)，
/// 默认动作必须跳过。
pub(super) fn dispatch_mouse(
    page: &mut Page,
    target: NodeId,
    type_: &'static str,
    client: (f32, f32),
    buttons: u16,
    modifiers: Modifiers,
) -> bool {
    let mut event = MouseEvent::new(type_, true, true);
    event.detail = 1;
    event.client_x = client.0 as i32;
    event.client_y = client.1 as i32;
    event.button = 0;
    event.buttons = buttons;
    event.ctrl_key = modifiers.ctrl;
    event.shift_key = modifiers.shift;
    event.alt_key = modifiers.alt;
    page.document
        .borrow_mut()
        .dispatch(target, &mut event.event)
}

/// 派发滚轮事件（wheel）到 `target`。
///
/// `delta` 为 UI Events 语义（正值 deltaY = 页面向下滚），单位由 `mode`
/// 标注；简化档的 `WheelEvent` 数据面无坐标与修饰键字段。bubbles=true、
/// cancelable=true。返回「未取消」。
pub(super) fn dispatch_wheel(
    page: &mut Page,
    target: NodeId,
    delta: (f64, f64),
    mode: DeltaMode,
) -> bool {
    let mut event = WheelEvent::new("wheel", true, true);
    event.delta_x = delta.0;
    event.delta_y = delta.1;
    event.delta_mode = mode;
    page.document
        .borrow_mut()
        .dispatch(target, &mut event.event)
}

/// 派发键盘事件（keydown）到 `target`。
///
/// `key` / `code` 为 UI Events 键值与物理键位字符串；bubbles=true、
/// cancelable=true。返回「未取消」。
pub(super) fn dispatch_key(
    page: &mut Page,
    target: NodeId,
    key: &str,
    code: &str,
    modifiers: Modifiers,
    repeat: bool,
) -> bool {
    let mut event = KeyboardEvent::new("keydown", true, true);
    event.key = key.to_owned();
    event.code = code.to_owned();
    event.ctrl_key = modifiers.ctrl;
    event.shift_key = modifiers.shift;
    event.alt_key = modifiers.alt;
    event.repeat = repeat;
    page.document
        .borrow_mut()
        .dispatch(target, &mut event.event)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline;
    use lavacat_dom::{Event, EventListener};
    use std::cell::RefCell;
    use std::rc::Rc;

    type Log = Rc<RefCell<Vec<&'static str>>>;

    /// 鼠标事件记录器：按事件类型记入日志；`prevent_click` 为真时对 click
    /// 调 [`Event::prevent_default`]（模拟页面监听器取消默认动作）。
    struct ClickLogger {
        log: Log,
        prevent_click: bool,
    }

    impl EventListener for ClickLogger {
        fn handle_event(&mut self, event: &mut Event) {
            let label = match event.type_() {
                "mousedown" => "mousedown",
                "mouseup" => "mouseup",
                "click" => "click",
                _ => "other",
            };
            self.log.borrow_mut().push(label);
            if self.prevent_click && event.type_() == "click" {
                event.prevent_default();
            }
        }
    }

    /// 块级链接页 + 命中节点（布局 200px 视口，点 (10, 5) 命中 `<a>` 盒）。
    fn link_page(log: &Log, prevent_click: bool) -> (Page, NodeId) {
        let page = pipeline::load_page(
            "<body><a href=\"/target\" style=\"display: block; height: 20px\">block link</a></body>",
            "body { margin: 0 }",
        );
        let shaper = lavacat_text::ParleyTextShaper::new();
        let root = pipeline::layout_page(&page, &shaper, 200.0).expect("root");
        let node = pipeline::hit_test(&root, 10.0, 5.0).expect("命中链接");
        page.document.borrow_mut().add_listener(
            node,
            "mousedown",
            false,
            Box::new(ClickLogger {
                log: Rc::clone(log),
                prevent_click: false,
            }),
        );
        page.document.borrow_mut().add_listener(
            node,
            "mouseup",
            false,
            Box::new(ClickLogger {
                log: Rc::clone(log),
                prevent_click: false,
            }),
        );
        page.document.borrow_mut().add_listener(
            node,
            "click",
            false,
            Box::new(ClickLogger {
                log: Rc::clone(log),
                prevent_click,
            }),
        );
        (page, node)
    }

    /// ① click 派发且默认导航仍发生：三事件按序派发、click 未取消——
    /// app 侧据此执行链接导航（默认动作）。
    #[test]
    fn click_sequence_dispatches_and_default_navigation_runs() {
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        let (mut page, target) = link_page(&log, false);
        let modifiers = Modifiers::default();

        // app.rs 的点击序列：mousedown（主键按住 buttons=1）→ mouseup →
        // click（释放且未拖动才派发，现语义）。
        assert!(dispatch_mouse(
            &mut page,
            target,
            "mousedown",
            (10.0, 5.0),
            1,
            modifiers
        ));
        assert!(dispatch_mouse(
            &mut page,
            target,
            "mouseup",
            (10.0, 5.0),
            0,
            modifiers
        ));
        assert!(
            dispatch_mouse(&mut page, target, "click", (10.0, 5.0), 0, modifiers),
            "无取消监听器：click 未取消 → 默认导航执行"
        );
        assert_eq!(
            *log.borrow(),
            ["mousedown", "mouseup", "click"],
            "点击序列 mousedown → mouseup → click 完整派发"
        );
    }

    /// ② 注入测试监听器 preventDefault 后默认导航被跳过——「先派发后默认」
    /// 顺序的证据：监听器在 click 派发中置 defaultPrevented，导航判定
    /// （dispatch 返回值）在其后读到 false。mousedown/mouseup 不受影响。
    #[test]
    fn prevent_default_click_skips_default_navigation() {
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        let (mut page, target) = link_page(&log, true);
        let modifiers = Modifiers::default();

        assert!(dispatch_mouse(
            &mut page,
            target,
            "mousedown",
            (10.0, 5.0),
            1,
            modifiers
        ));
        assert!(dispatch_mouse(
            &mut page,
            target,
            "mouseup",
            (10.0, 5.0),
            0,
            modifiers
        ));
        assert!(
            !dispatch_mouse(&mut page, target, "click", (10.0, 5.0), 0, modifiers),
            "preventDefault 后 dispatch 返回已取消 → 默认导航被跳过"
        );
        assert_eq!(
            *log.borrow(),
            ["mousedown", "mouseup", "click"],
            "事件照常派发，被取消的只是默认动作"
        );
    }

    /// ③ 生命周期（pipeline 单处钩子）：按信号 post、排空派发——
    /// DOMContentLoaded 在解析后、load 在子资源 settle 后，各恰一次、FIFO
    /// 保序。与 tests/chrome.rs 的集成测试互补（那里走完整抓取编排）。
    #[test]
    fn lifecycle_posts_dispatch_exactly_once_per_signal_in_fifo_order() {
        let mut page = pipeline::load_page("<body>hi</body>", "");
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        let root = page.document.borrow().root();
        let recorder = |log: &Log, label: &'static str| {
            let log = Rc::clone(log);
            Box::new(move |_event: &mut Event| log.borrow_mut().push(label))
                as Box<dyn EventListener>
        };
        page.document.borrow_mut().add_listener(
            root,
            lavacat_dom::DOM_CONTENT_LOADED,
            false,
            recorder(&log, "dcl"),
        );
        page.document.borrow_mut().add_listener(
            root,
            lavacat_dom::LOAD,
            false,
            recorder(&log, "load"),
        );

        // 无信号：不 post、不派发
        let mut event_loop = lavacat_dom::EventLoop::new();
        page.post_lifecycle_tasks(&mut event_loop, PendingLifecycle::default());
        event_loop.run_pending_tasks(&mut page.document.borrow_mut());
        assert!(log.borrow().is_empty(), "信号未到不派发");

        // 只到解析信号：仅 DOMContentLoaded
        page.post_lifecycle_tasks(
            &mut event_loop,
            PendingLifecycle {
                dom_content_loaded: true,
                load: false,
            },
        );
        event_loop.run_pending_tasks(&mut page.document.borrow_mut());
        assert_eq!(*log.borrow(), ["dcl"], "仅 DOMContentLoaded 派发");

        // settle 信号到：load 恰一次
        page.post_lifecycle_tasks(
            &mut event_loop,
            PendingLifecycle {
                dom_content_loaded: false,
                load: true,
            },
        );
        event_loop.run_pending_tasks(&mut page.document.borrow_mut());
        assert_eq!(
            *log.borrow(),
            ["dcl", "load"],
            "DOMContentLoaded 先于 load，各恰一次"
        );

        // 队列已空：重复排空不重复派发
        event_loop.run_pending_tasks(&mut page.document.borrow_mut());
        assert_eq!(log.borrow().len(), 2, "排空后无重复派发");
    }

    /// 滚轮/键盘事件在命中节点与文档根上的派发与取消语义（字段填充对
    /// 监听器不可见是 K1 登记偏差，字段面由检视覆盖）。
    #[test]
    fn wheel_and_key_dispatch_gating() {
        let mut page = pipeline::load_page("<body>x</body>", "");
        let root_node = page.document.borrow().root();
        let hits = Rc::new(RefCell::new(Vec::new()));
        let wheel_hits = Rc::clone(&hits);
        page.document.borrow_mut().add_listener(
            root_node,
            "wheel",
            false,
            Box::new(move |event: &mut Event| {
                wheel_hits.borrow_mut().push(event.type_().to_owned());
                event.prevent_default();
            }),
        );
        assert!(
            !dispatch_wheel(&mut page, root_node, (0.0, -40.0), DeltaMode::Line),
            "wheel 被 preventDefault → 默认滚动跳过"
        );
        assert_eq!(*hits.borrow(), ["wheel"]);

        let key_hits = Rc::new(RefCell::new(Vec::new()));
        page.document.borrow_mut().add_listener(
            root_node,
            "keydown",
            false,
            Box::new(move |_event: &mut Event| key_hits.borrow_mut().push("keydown")),
        );
        assert!(
            dispatch_key(
                &mut page,
                root_node,
                "PageDown",
                "PageDown",
                Modifiers::default(),
                false
            ),
            "keydown 未取消 → 默认滚动执行"
        );
        assert_eq!(*hits.borrow(), ["wheel"], "wheel 监听器不收 keydown");
    }

    /// chrome 抽象键 → DOM key/code 映射（字符键大写进 code）。
    #[test]
    fn dom_key_names_map_characters_and_named_keys() {
        let (key, code) = dom_key_names(ui::Key::Character('a'));
        assert_eq!((key.as_str(), code.as_str()), ("a", "KeyA"));
        let (key, code) = dom_key_names(ui::Key::F5);
        assert_eq!((key.as_str(), code.as_str()), ("F5", "F5"));
        let (key, _) = dom_key_names(ui::Key::Left);
        assert_eq!(key.as_str(), "ArrowLeft");
    }
}
