// Synchronous testharness subset for the vendored, reviewed DOM scripts.
// An assertion in a listener must count even if dispatch catches its exception.
var __wptResult = "";
var __wptChecks = 0;
var __wptFailed = false;

function __check(value) {
    ++__wptChecks;
    if (!value) __wptFailed = true;
}
function assert_equals(actual, expected) { __check(Object.is(actual, expected)); }
function assert_not_equals(actual, expected) { __check(!Object.is(actual, expected)); }
function assert_true(value) { __check(value === true); }
function assert_array_equals(actual, expected) {
    __check(actual.length === expected.length);
    for (let i = 0; i < expected.length; ++i) {
        __check((i in actual) === (i in expected) && Object.is(actual[i], expected[i]));
    }
}
function __throws(fn, check) {
    try { fn(); } catch (error) { __check(check(error)); return; }
    __check(false);
}
function assert_throws_exactly(value, fn) { __throws(fn, e => Object.is(e, value)); }
function assert_throws_js(type, fn) { __throws(fn, e => e != null && e.constructor === type); }
function assert_throws_dom(name, fn) {
    __throws(fn, e => typeof DOMException !== "undefined" && e instanceof DOMException && e.name === name);
}

function test(fn) {
    __wptChecks = 0;
    __wptFailed = false;
    let code = "P";
    try {
        fn();
        if (!__wptChecks) throw new Error("empty synchronous WPT");
    } catch (error) {
        if (error instanceof TypeError) code = "T";
        else if (error instanceof ReferenceError) code = "R";
        else throw error;
    }
    __wptResult += __wptFailed ? "A" : code;
}
