// LavaCat 实机验收站（仅回环，端口 8472）。
//
// 用途：为 Computer Use 实机验收提供可复现的页面与端点。浏览器本身没有
// 无头模式，页面进程、认证器与媒体分别使用 /jsrunner.html、/webauthn.html 和 /media.html，
// 均由下方的静态路由提供。本服务器负责把判据变成固定 URL，
// 并用 /stats 记录每个 URL 的请求次数，使「缓存命中 / 字体去重 / 302 落点」
// 这类不可见行为可以被计数断言。
//
// 运行：node tools/acceptance/server.cjs      （PORT 环境变量可覆盖端口）
// 索引：http://127.0.0.1:8472/
//
// 约定：
// - pages/ 下除 batch1 的动态别名外，一律按 URL 路径静态出文件
//   （/core/ → pages/core/index.html，/legacy/t3/links.html → 同名文件）。
// - 需要响应头（302、Cache-Control、charset=gbk）或跨目录取字节（字体）的
//   路由在下方显式登记，避免把「验收前提」藏进页面 HTML。

const http = require("node:http");
const { readFileSync, existsSync, statSync } = require("node:fs");
const { join, extname, sep } = require("node:path");

const PAGES = join(__dirname, "pages");
const REPO = join(__dirname, "..", "..");
const PORT = Number(process.env.PORT || 8472);

// 显式路由：URL → pages/ 下文件。带特殊响应头的走独立分支。
const ALIASES = {
  "/k2": "batch1/k2/k2-visual.html",
  "/k2z": "batch1/k2/k2-zoom.html",
  "/k2u": "batch1/k2/k2-decoration.html",
  "/k2one": "batch1/k2/k2-link-single.html",
  "/k2a": "batch1/k2/k2-link-author.html",
  "/font": "batch1/k4/font-face.html",
  "/font404": "batch1/k4/font-missing.html",
  "/landing/dir/page.html": "batch1/k3/landing-page.html",
  "/landing/dir/sub.html": "batch1/k3/landing-sub.html",
  "/landing/dir/dot.png": "core/dot.png",
  // K13 图片格式 + favicon 两态页（批次 2）
  "/k13": "batch2/k13/formats.html",
  "/k13icon": "batch2/k13/favicon-link.html",
  "/k13noicon": "batch2/k13/favicon-nolink.html",
  // K6 容器滚动三页（批次 2）：静态路径 pages/batch2/k6/*.html 亦可直接访问
  "/k6nested": "batch2/k6/nested-scroll.html",
  "/k6hidden": "batch2/k6/hidden-clip.html",
  "/k6bar": "batch2/k6/container-scrollbar.html",
  // K5 脚本演示页（批次 2）：事件驱动 DOM 变更 + 定时器 + 两段 inline 脚本
  "/k5script": "batch2/k5/script-demo.html",
};

// K13 formats 页四张 8x8 fixture：URL → crates/lavacat-paint/tests/data/ 下的
// 文件名（复用解码单测的同一份二进制，不在 pages/ 重复入库）。
const K13_IMAGES = {
  "/k13/img/png.png": "k13-8x8.png",
  "/k13/img/jpeg.jpeg": "k13-8x8.jpeg",
  "/k13/img/gif.gif": "k13-8x8.gif",
  "/k13/img/webp.webp": "k13-8x8.webp",
};

const MIME = {
  ".mp4": "video/mp4",
  ".webm": "video/webm",
  ".ogg": "audio/ogg",
  ".html": "text/html; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".png": "image/png",
  ".svg": "image/svg+xml",
  ".ttf": "font/ttf",
  ".hex": "text/plain; charset=ascii",
  ".ico": "image/x-icon",
  ".gif": "image/gif",
  ".webp": "image/webp",
  ".jpeg": "image/jpeg",
  ".jpg": "image/jpeg",
};

const counts = new Map();
const bump = (key) => counts.set(key, (counts.get(key) || 0) + 1);

function send(res, status, headers, body) {
  res.writeHead(status, headers);
  res.end(body);
}

// SVG-4. Only the native window test holds the first response for each
// icon. Manual visits work without a second client or any timing controls.
const iconColors = new Map([["old", "#be2554"], ["new", "#116652"]]);
const holdFirst = new Set(process.env.LAVACAT_TEST_HOLD_ICONS === "1" ? iconColors.keys() : []);
const heldIcons = new Map();

function sendTestIcon(res, key) {
  const body = `<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="${iconColors.get(key)}"/></svg>`;
  const finish = () => send(res, 200, { "Content-Type": MIME[".svg"], "Cache-Control": "no-store" }, body);
  if (!holdFirst.delete(key)) return finish();
  const timer = setTimeout(() => {
    heldIcons.delete(key);
    send(res, 504, {}, "test did not release icon");
  }, 15000);
  heldIcons.set(key, () => {
    clearTimeout(timer);
    heldIcons.delete(key);
    finish();
  });
  res.on("close", () => {
    clearTimeout(timer);
    heldIcons.delete(key);
  });
}

function sendFile(res, file, extraHeaders = {}) {
  if (!existsSync(file) || !statSync(file).isFile()) {
    send(res, 404, { "Content-Type": "text/plain; charset=utf-8" }, "not found");
    return;
  }
  send(
    res,
    200,
    { "Content-Type": MIME[extname(file)] ?? "application/octet-stream", ...extraHeaders },
    readFileSync(file)
  );
}

// RFC 9110 §§14, 15.3.7. Fixtures are local, synthetic and under 1 MB.
function sendMedia(req, res, fileName) {
  if (!/^[a-z0-9_-]+\.(mp4|webm|ogg|png)$/.test(fileName)) {
    return send(res, 404, {}, "");
  }
  const file = join(REPO, "tools", "acceptance", "assets", "media", fileName);
  if (!existsSync(file)) return send(res, 404, {}, "");
  const data = readFileSync(file);
  const etag = '"' + require("node:crypto").createHash("sha256").update(data).digest("hex") + '"';
  const headers = { "Accept-Ranges": "bytes", "Content-Type": MIME[extname(file)], ETag: etag };
  const range = req.headers.range;
  if (!range || (req.headers["if-range"] && req.headers["if-range"] !== etag)) {
    return send(res, 200, { ...headers, "Content-Length": data.length }, data);
  }
  bump("media.range");
  const match = /^bytes=(\d*)-(\d*)$/.exec(range);
  const start = match && match[1] ? Number(match[1]) : Math.max(0, data.length - Number(match?.[2]));
  const end = match && match[1] && match[2] ? Math.min(Number(match[2]), data.length - 1) : data.length - 1;
  if (!match || !Number.isSafeInteger(start) || start > end || start >= data.length) {
    bump("media.416");
    return send(res, 416, { ...headers, "Content-Range": "bytes */" + data.length }, "");
  }
  bump("media.206");
  return send(res, 206, { ...headers, "Content-Length": end - start + 1,
    "Content-Range": "bytes " + start + "-" + end + "/" + data.length }, data.subarray(start, end + 1));
}

function resolveStatic(url) {
  // URL 路径直接映射到 pages/；目录补 index.html
  const clean = join(PAGES, url);
  if (clean !== PAGES && !clean.startsWith(PAGES + sep)) return null; // 防目录穿越
  if (existsSync(clean) && statSync(clean).isDirectory()) return join(clean, "index.html");
  return clean;
}

http
  .createServer((req, res) => {
    const url = req.url.split("?")[0].split("#")[0];
    let decoded;
    try { decoded = decodeURIComponent(url); } catch { return send(res, 400, {}, ""); }
    if (decoded.includes("\0")) return send(res, 400, {}, "");
    console.log(`REQ ${req.method} ${decoded} ua=${req.headers["user-agent"] ?? "-"}`);
    bump(decoded);

    const testIcon = /^\/platform\/late-(old|new)\.svg$/.exec(decoded);
    if (testIcon && req.method === "GET") return sendTestIcon(res, testIcon[1]);
    // Use a distinct control path. /stats counts requests of all methods.
    const control = /^\/release\/platform\/late-(old|new)\.svg$/.exec(decoded);
    if (control && req.method === "POST") {
      const release = heldIcons.get(control[1]);
      if (!release) return send(res, 409, {}, "no held icon");
      release();
      return send(res, 204, {}, "");
    }
    if (decoded.startsWith("/media/")) {
      return sendMedia(req, res, decoded.slice("/media/".length));
    }
    if (decoded === "/stats") {
      send(res, 200, { "Content-Type": "application/json; charset=utf-8" }, JSON.stringify(Object.fromEntries(counts), null, 0));
      return;
    }
    if (decoded === "/reset") {
      counts.clear();
      send(res, 200, { "Content-Type": "text/plain; charset=utf-8" }, "reset");
      return;
    }
    if (["/budget/large.css", "/budget/large.js", "/budget/large.html"].includes(decoded)) {
      // 声明超过 10 MiB，随即关闭；预检应先报告超限，不能等到截断错误。
      return send(res, 200, { "Content-Length": 10 * 1024 * 1024 + 1, Connection: "close" }, "");
    }
    if (decoded === "/gbk") {
      // GBK 页面字节：由 gbk-page.src.html 经 iconv 预生成（见 README）
      const hex = readFileSync(join(PAGES, "batch1/k3/gbk-page.hex"), "utf8").trim();
      send(res, 200, { "Content-Type": "text/html; charset=gbk" }, Buffer.from(hex, "hex"));
      return;
    }
    if (decoded === "/policy-redirect.js") {
      const other = req.headers.host === `localhost:${PORT}` ? "127.0.0.1" : "localhost";
      return send(res, 302, { Location: `http://${other}:${PORT}/policy-blocked.js` }, "");
    }
    if (decoded === "/redir") {
      send(res, 302, { Location: "/landing/dir/page.html" }, "");
      return;
    }
    if (decoded === "/cached") {
      send(
        res,
        200,
        { "Content-Type": "text/html; charset=utf-8", "Cache-Control": "max-age=120" },
        readFileSync(join(PAGES, "batch1/k3/cached.html"))
      );
      return;
    }
    if (decoded === "/font/fill.css") {
      // 32 个不同的 URL 和 family，复用同一份入库的 OFL 字体。
      const rules = Array.from({ length: 32 }, (_, i) =>
        `@font-face { font-family: Slot${i}; src: url("/font/slot-${i}.ttf"); }`
      );
      return send(res, 200, { "Content-Type": "text/css" }, rules.join("\n"));
    }
    if (decoded === "/font/broken.ttf") {
      return send(res, 200, { "Content-Type": "font/ttf" }, "invalid font data");
    }
    if (decoded === "/font/space-mono.ttf" || decoded === "/font/no-store.ttf" ||
        /^\/font\/slot-(?:[0-9]|[12][0-9]|3[01])\.ttf$/.test(decoded)) {
      const policy = decoded === "/font/no-store.ttf" ? { "Cache-Control": "no-store" } : {};
      return sendFile(res, join(REPO, "crates/lavacat-text/tests/data/SpaceMono-Regular.ttf"), policy);
    }
    if (decoded === "/favicon.ico") {
      // K13 回落图标：与两态页 ① 的 link 图标同一份 16x16 橙色 ICO，
      // 但 URL 不同 —— /stats 可分别断言 link 优先与 favicon.ico 回落
      sendFile(res, join(REPO, "crates/lavacat-paint/tests/data/k13-16x16.ico"));
      return;
    }
    if (decoded === "/k13-link-icon.ico") {
      sendFile(res, join(REPO, "crates/lavacat-paint/tests/data/k13-16x16.ico"));
      return;
    }
    if (K13_IMAGES[decoded]) {
      sendFile(res, join(REPO, "crates/lavacat-paint/tests/data", K13_IMAGES[decoded]));
      return;
    }

    const alias = Object.hasOwn(ALIASES, decoded) && ALIASES[decoded];
    if (alias) {
      sendFile(res, join(PAGES, alias));
      return;
    }

    const file = resolveStatic(decoded === "/" ? "/index.html" : decoded);
    if (file) {
      sendFile(res, file);
      return;
    }
    send(res, 404, { "Content-Type": "text/plain; charset=utf-8" }, "not found");
  })
  .listen(PORT, "127.0.0.1", () => {
    console.log(`LavaCat acceptance server: http://127.0.0.1:${PORT}`);
  });
