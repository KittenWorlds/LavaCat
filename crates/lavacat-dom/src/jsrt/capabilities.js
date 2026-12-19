// Host task source for WebAuthn §5.1 and HTML §4.8.11. The returned function
// is rooted by the adapter. Neither it nor the request table is a page global.
(function install(submit, elementName, secure) {
    "use strict";
    const pending = new Map();
    const parse = JSON.parse, encode = JSON.stringify;
    const buffer = bytes => new Uint8Array(bytes).buffer;
    class DOMException extends Error {
        constructor(message = "", name = "Error") { super(message); this.name = name; }
    }
    const error = name => name === "TypeError" ? new TypeError() : new DOMException("", name);
    class AbortSignal {
        constructor() { this.aborted = false; this.listeners = new Set(); }
        addEventListener(type, fn) { if (type === "abort") this.listeners.add(fn); }
        removeEventListener(type, fn) { if (type === "abort") this.listeners.delete(fn); }
        throwIfAborted() { if (this.aborted) throw this.reason; }
    }
    class AbortController {
        constructor() { this.signal = new AbortSignal(); }
        abort(reason = error("AbortError")) {
            const signal = this.signal;
            if (signal.aborted) return;
            signal.aborted = true;
            signal.reason = reason;
            const event = {type:"abort", target:signal};
            for (const fn of [...signal.listeners]) fn.call(signal, event);
            if (signal.onabort) signal.onabort(event);
        }
    }
    function request(op, payload, decode, signal) {
        return new Promise((resolve, reject) => {
            if (signal) signal.throwIfAborted();
            const id = submit(op, encode(payload));
            if (!id) throw error("NotAllowedError");
            const abort = () => {
                if (!pending.delete(id)) return;
                submit("abort", String(id));
                reject(signal.reason);
            };
            pending.set(id, (json, failure) => {
                if (signal) signal.removeEventListener("abort", abort);
                if (failure) return reject(error(failure));
                try { resolve(decode(parse(json))); }
                catch (_) { reject(error("UnknownError")); }
            });
            if (signal) signal.addEventListener("abort", abort);
        });
    }

    // Copy exactly the view's slice (including DataView and nonzero offsets).
    function bytes(value, limit) {
        const view = value instanceof ArrayBuffer ? new Uint8Array(value)
            : ArrayBuffer.isView(value) ? new Uint8Array(value.buffer, value.byteOffset, value.byteLength)
            : null;
        if (!view) throw new TypeError("Expected BufferSource");
        if (!view.length || view.length > limit) throw error("DataError");
        return Array.from(view);
    }
    function boundedList(list, convert) {
        if (list === undefined) return [];
        if (!Array.isArray(list) || list.length > 64) throw new TypeError("Invalid list");
        return list.map(convert);
    }
    const descriptor = d => ({
        id: bytes(d.id, 1023), type: d.type, transports: boundedList(d.transports, String)
    });
    class AuthenticatorResponse {
        constructor(data) { this.clientDataJSON = buffer(data.clientDataJSON); }
    }
    class AuthenticatorAttestationResponse extends AuthenticatorResponse {
        constructor(data) {
            super(data);
            this.attestationObject = buffer(data.attestationObject);
            this._transports = data.transports;
            this._authData = buffer(data.authenticatorData);
            this._publicKey = buffer(data.publicKey);
        }
        getTransports() { return this._transports.slice(); }
        getAuthenticatorData() { return this._authData.slice(0); }
        getPublicKey() { return this._publicKey.slice(0); }
        getPublicKeyAlgorithm() { return -7; }
    }
    class AuthenticatorAssertionResponse extends AuthenticatorResponse {
        constructor(data) {
            super(data);
            this.authenticatorData = buffer(data.authenticatorData);
            this.signature = buffer(data.signature);
            this.userHandle = data.userHandle == null ? null : buffer(data.userHandle);
        }
    }
    class PublicKeyCredential {
        constructor(data) {
            this.type = "public-key";
            this.id = data.id;
            this.rawId = buffer(data.rawId);
            this.authenticatorAttachment = data.authenticatorAttachment;
            this.response = data.response.attestationObject
                ? new AuthenticatorAttestationResponse(data.response)
                : new AuthenticatorAssertionResponse(data.response);
        }
        getClientExtensionResults() { return {}; }
        static isUserVerifyingPlatformAuthenticatorAvailable() {
            return secure ? request("uvpaa", {}, Boolean) : Promise.resolve(false);
        }
        static async getClientCapabilities() {
            return {
                userVerifyingPlatformAuthenticator:
                    await this.isUserVerifyingPlatformAuthenticatorAvailable(),
                conditionalGet: false, hybridTransport: false
            };
        }
    }
    async function credential(options, create) {
        if (!secure) throw error("SecurityError");
        const pk = options && options.publicKey;
        if (!pk || options.mediation === "conditional") throw error("NotSupportedError");
        const data = {challenge: bytes(pk.challenge, 1024), timeout: pk.timeout};
        if (create) {
            data.rp = {id:pk.rp.id, name:pk.rp.name};
            data.user = {id:bytes(pk.user.id, 64), name:pk.user.name, displayName:pk.user.displayName};
            data.pubKeyCredParams = boundedList(pk.pubKeyCredParams, p => ({type:p.type, alg:p.alg}));
            data.excludeCredentials = boundedList(pk.excludeCredentials, descriptor);
            const s = pk.authenticatorSelection || {};
            data.authenticatorSelection = {authenticatorAttachment:s.authenticatorAttachment,
                residentKey:s.residentKey, requireResidentKey:s.requireResidentKey,
                userVerification:s.userVerification};
        } else {
            data.rpId = pk.rpId;
            data.allowCredentials = boundedList(pk.allowCredentials, descriptor);
            data.userVerification = pk.userVerification;
        }
        return request(create ? "create" : "get", data, value => new PublicKeyCredential(value), options.signal);
    }
    Object.assign(globalThis, {
        window: globalThis, DOMException, AbortController, AbortSignal, PublicKeyCredential,
        AuthenticatorResponse, AuthenticatorAttestationResponse, AuthenticatorAssertionResponse,
        navigator: {credentials: {
            create: options => credential(options, true),
            get: options => credential(options, false)
        }}
    });
    Object.defineProperty(globalThis, "isSecureContext", {value: secure});

    // State mirrors receive host updates before the corresponding media event.
    const states = new Map();
    function state(node) {
        if (!states.has(node)) states.set(node, {
            currentTime:0, duration:null, paused:true, ended:false, muted:false, volume:1,
            readyState:0, networkState:0, videoWidth:0, videoHeight:0, error:null
        });
        return states.get(node);
    }
    function command(el, action, value) {
        const payload = {node:el.__node, action, value};
        if (action === "play") return request("media", payload, () => undefined);
        if (!submit("media", encode(payload))) throw error("NotAllowedError");
    }
    class HTMLMediaElement {
        play() { return command(this, "play"); }
        pause() { command(this, "pause"); state(this.__node).paused = true; }
        load() { command(this, "load"); }
        get src() { return this.getAttribute("src") || ""; }
        set src(value) { this.setAttribute("src", String(value)); this.load(); }
        get currentTime() { return state(this.__node).currentTime; }
        set currentTime(n) {
            n = Number(n);
            if (!Number.isFinite(n)) throw new TypeError();
            command(this, "seek", n);
            state(this.__node).currentTime = Math.max(0, n);
        }
        get muted() { return state(this.__node).muted; }
        set muted(value) {
            command(this, "muted", !!value);
            state(this.__node).muted = !!value;
        }
        get volume() { return state(this.__node).volume; }
        set volume(n) {
            n = Number(n);
            if (!Number.isFinite(n)) throw new TypeError();
            if (n < 0 || n > 1) throw error("IndexSizeError");
            command(this, "volume", n);
            state(this.__node).volume = n;
        }
        get playbackRate() { return 1; }
        set playbackRate(n) { if (Number(n) !== 1) throw error("NotSupportedError"); }
        get duration() { return state(this.__node).duration ?? NaN; }
    }
    for (const key of ["paused","ended","readyState","networkState","error","currentSrc","seeking"]) {
        Object.defineProperty(HTMLMediaElement.prototype, key, {get() {
            return state(this.__node)[key] ?? (key === "currentSrc" ? "" : key === "seeking" ? false : null);
        }});
    }
    for (const [key, value] of Object.entries({HAVE_NOTHING:0, HAVE_METADATA:1, HAVE_CURRENT_DATA:2,
        HAVE_FUTURE_DATA:3, HAVE_ENOUGH_DATA:4, NETWORK_EMPTY:0, NETWORK_IDLE:1,
        NETWORK_LOADING:2, NETWORK_NO_SOURCE:3})) {
        Object.defineProperty(HTMLMediaElement, key, {value});
        Object.defineProperty(HTMLMediaElement.prototype, key, {value});
    }
    class HTMLVideoElement extends HTMLMediaElement {
        get videoWidth() { return state(this.__node).videoWidth; }
        get videoHeight() { return state(this.__node).videoHeight; }
    }
    class HTMLAudioElement extends HTMLMediaElement {}
    Object.assign(globalThis, {HTMLMediaElement, HTMLVideoElement, HTMLAudioElement});
    const wrap = __wrap;
    globalThis.__wrap = function(id) {
        if (__els.has(id)) return __els.get(id);
        const el = wrap(id);
        const name = elementName(id);
        if (name === "video" || name === "audio") {
            Object.setPrototypeOf(el, (name === "video" ? HTMLVideoElement : HTMLAudioElement).prototype);
            if (!states.has(id)) state(id).muted = el.getAttribute("muted") != null;
        }
        return el;
    };
    // Capture intrinsics before installing page code. Checkpointing must not
    // run accessors, proxy traps on nested values, or user toJSON methods.
    const realm = globalThis, names = Object.getOwnPropertyNames;
    const describe = Object.getOwnPropertyDescriptor, define = Object.defineProperty;
    const create = Object.create, own = Object.hasOwn, finite = Number.isFinite;
    const clearPending = pending.clear.bind(pending);
    const baseline = create(null);
    for (const key of names(realm)) baseline[key] = true;
    function scalar(value) {
        return value === null || typeof value === "boolean" || finite(value) ||
            (typeof value === "string" && value.length <= 16384);
    }
    function saveGlobals() {
        const result = create(null), keys = names(realm);
        let budget = 65536;
        for (let i = 0; i < keys.length && i < 4096 && budget > 0; ++i) {
            const name = keys[i];
            if (baseline[name] || name.length > 256) continue;
            const d = describe(realm, name);
            if (!d || !own(d, "value") || !d.writable || !scalar(d.value)) continue;
            const cost = encode(name).length + encode(d.value).length + 2;
            if (cost > budget) continue;
            budget -= cost;
            result[name] = d.value;
        }
        return encode(result);
    }
    function restoreGlobals(payload) {
        // Replaying registration code must never repeat a device operation.
        clearPending();
        const values = parse(payload), keys = names(values);
        for (let i = 0; i < keys.length; ++i) {
            const name = keys[i];
            if (baseline[name] || !scalar(values[name])) continue;
            const d = describe(realm, name);
            if (d && (!own(d, "value") || !d.writable)) continue;
            const descriptor = create(null);
            descriptor.value = values[name];
            if (!d) descriptor.writable = descriptor.enumerable = descriptor.configurable = true;
            define(realm, name, descriptor);
        }
    }
    return function receive(id, payload, failure, node, action) {
        if (action === "save") return saveGlobals();
        if (action === "restore") return restoreGlobals(payload);
        if (!id) return void Object.assign(state(node), parse(payload));
        const settle = pending.get(id);
        pending.delete(id);
        if (settle) settle(payload, failure);
    };
})
