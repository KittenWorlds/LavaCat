// DOM §2.2, §2.4, §2.9. Only propagation flags cross the synchronous
// callback bridge. Event identity, subclasses and arbitrary detail stay in JS.
(function installEvents(now, dispatch) {
  "use strict";
  const states = new WeakMap();
  let active = null;

  function eventType(value, count) {
    if (!count || typeof value === "symbol") throw new TypeError("Event requires a string type");
    return String(value);
  }

  function initialize(state, type, bubbles, cancelable) {
    if (state.dispatching) return false;
    state.type = type;
    state.bubbles = !!bubbles;
    state.cancelable = !!cancelable;
    state.target = null;
    state.stopped = state.immediate = state.prevented = false;
    return true;
  }

  class Event {
    constructor(type, init = undefined) {
      // Web IDL converts the required DOMString before the dictionary.
      type = eventType(type, arguments.length);
      if (init != null && typeof init !== "object" && typeof init !== "function") {
        throw new TypeError("EventInit must be a dictionary");
      }
      const state = { phase: 0, current: null, dispatching: false };
      initialize(state, type, init && init.bubbles, init && init.cancelable);
      state.composed = !!(init && init.composed);
      state.timeStamp = now();
      states.set(this, state);
      // No script-visible operation may manufacture trusted input.
      Object.defineProperty(this, "isTrusted", { enumerable: true, get: () => false });
    }
    get type() { return states.get(this).type; }
    get bubbles() { return states.get(this).bubbles; }
    get cancelable() { return states.get(this).cancelable; }
    get composed() { return states.get(this).composed; }
    get timeStamp() { return states.get(this).timeStamp; }
    get target() { return states.get(this).target; }
    get srcElement() { return states.get(this).target; }
    get currentTarget() { return states.get(this).current; }
    get eventPhase() { return states.get(this).phase; }
    get defaultPrevented() { return states.get(this).prevented; }
    get returnValue() { return !states.get(this).prevented; }
    set returnValue(value) {
      const state = states.get(this);
      if (!value && state.cancelable) state.prevented = true;
    }
    get cancelBubble() { return states.get(this).stopped; }
    set cancelBubble(value) { if (value) states.get(this).stopped = true; }
    stopPropagation() { states.get(this).stopped = true; }
    stopImmediatePropagation() {
      const state = states.get(this);
      state.stopped = state.immediate = true;
    }
    preventDefault() {
      const state = states.get(this);
      if (state.cancelable) state.prevented = true;
    }
    initEvent(type, bubbles = false, cancelable = false) {
      initialize(states.get(this), eventType(type, arguments.length), bubbles, cancelable);
    }
  }

  class CustomEvent extends Event {
    constructor(type, init = undefined) {
      if (!arguments.length) throw new TypeError("CustomEvent requires a type");
      super(type, init);
      const detail = init == null ? null : init.detail;
      states.get(this).detail = detail === undefined ? null : detail;
    }
    get detail() { return states.get(this).detail; }
    initCustomEvent(type, bubbles = false, cancelable = false, detail = null) {
      const state = states.get(this);
      if (initialize(state, eventType(type, arguments.length), bubbles, cancelable)) {
        state.detail = detail;
      }
    }
  }

  ["NONE", "CAPTURING_PHASE", "AT_TARGET", "BUBBLING_PHASE"].forEach((name, value) => {
    for (const holder of [Event, Event.prototype]) {
      Object.defineProperty(holder, name, { value, enumerable: true });
    }
  });
  Object.assign(globalThis, { Event, CustomEvent });

  const target = id => id === 0 ? document : __wrap(id);
  function finish(state) {
    state.phase = 0;
    state.current = null;
    state.stopped = state.immediate = state.dispatching = false;
  }

  globalThis.__dispatch = function(node, event) {
    // Retain the legacy embedding shorthand for strings and { type, ... }.
    if (!states.has(event)) {
      if (typeof event === "string") event = new Event(event);
      else if (event && typeof event.type === "string") event = new Event(event.type, event);
      else throw new TypeError("dispatchEvent requires an event with a type");
    }
    const state = states.get(event);
    if (state.dispatching) throw new DOMException("Already dispatching", "InvalidStateError");
    const previous = active;
    state.target = target(node);
    state.dispatching = true;
    active = event;
    try {
      if (!state.stopped && !dispatch(node, state.type, state.bubbles, state.cancelable)) {
        state.prevented = true;
      }
      return !state.prevented;
    } finally {
      active = previous;
      finish(state);
    }
  };

  globalThis.__invoke_listener = function(idx, phase, type, bubbles, cancelable,
                                         targetId, currentId, fields, prevented) {
    const event = active || new Event(type, { bubbles, cancelable });
    const state = states.get(event);
    if (fields) Object.assign(event, JSON.parse(fields));
    state.dispatching = true;
    state.phase = phase;
    state.target = target(targetId);
    state.current = target(currentId);
    if (prevented) state.prevented = true;
    let error = null;
    try { __fns[idx].call(state.current, event); }
    catch (e) { error = __msg(e); }
    const outcome = {
      stopped: state.stopped, immediate: state.immediate, prevented: state.prevented, error
    };
    if (!active) finish(state);
    return outcome;
  };
})(__dom_event_time, __dom_dispatch);
