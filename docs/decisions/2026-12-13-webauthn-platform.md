# WebAuthn 平台边界（#22）

Windows 使用已有 windows-sys 0.61（MIT/Apache-2.0）的
Win32_Networking_WindowsWebServices，契约见 [Microsoft webauthn.h](https://github.com/microsoft/webauthn/blob/master/webauthn.h)。
直接使用微软生成的 ABI 可以传入浏览器的 HWND、规范化的 clientDataJSON、
平台 attachment、UV、resident 和 cancellation GUID。通用 CTAP 层不能访问
Windows Hello，面向 RP 的库也没有这些调用。要求 Windows 10 1903 或更新系统。

仅独立的 lavacat-webauthn-native 适配 crate 调用 FFI。系统验证父窗口归属，
所有输入字符串和字节数组覆盖同步调用期。作用域线程仅持 GUID 副本，收到取消或
到期时调用 WebAuthNCancelCurrentOperation。成功返回的系统缓冲按字段限制复制，
包括失败分支在内由配对 API 释放。操作系统受信，返回的认证器字节仍走 facade 校验。
CI 在 Windows 查询实际平台可用性，不在无人值守环境创建凭据。

macOS 的 AuthenticationServices 存在浏览器专用的 registration 和 assertion
接口，见 [Apple 浏览器授权管理器](https://developer.apple.com/documentation/authenticationservices/asauthorizationwebbrowserpublickeycredentialmanager)。
`xcrun clang -fsyntax-only -fmodules -fobjc-arc tools/webauthn/macos-probe.m` 验证 SDK 符号。
Apple 要求 [com.apple.developer.web-browser.public-key-credential](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.developer.web-browser.public-key-credential)
受管授权、签名和浏览器权限。仓库没有此签名能力，普通 app 的关联域名不能代替
任意网页 RP。发布前保持平台可用性为 false，USB 仍可用。不向 Apple 申请账户权限。
