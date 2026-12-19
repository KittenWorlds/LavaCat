// Consumer-side acceptance of MapleScenary's published C ABI. The middleware
// and its generated libraries live in the external project.
const std = @import("std");
const api = @cImport({
    @cInclude("maple_scenary.h");
});

fn checked(status: i32) !void {
    if (status == api.MAPLE_OK) return;
    std.debug.print("MapleScenary status {d}: {s}\n", .{ status, api.maple_last_error_message() });
    return error.Transport;
}

fn roundTrip(stream: bool) !void {
    var config: api.maple_config = undefined;
    api.maple_config_default(&config);
    config.force_stream = @intFromBool(stream);
    var left: ?*api.maple_channel = null;
    var right: ?*api.maple_channel = null;
    try checked(api.maple_pair(&config, &left, &right));
    defer api.maple_channel_free(left);
    defer api.maple_channel_free(right);

    // Wrap the descriptor ring, echoing each borrowed view before freeing it.
    var data: [4096]u8 = undefined;
    for (0..config.ring_capacity + 1) |i| {
        @memset(&data, @truncate(i));
        const count = 1 + i % data.len;
        const kind: u32 = @intCast(i + 1);
        try checked(api.maple_send(left, kind, &data, count));
        var msg: ?*api.maple_message = null;
        try checked(api.maple_recv(right, 5000, &msg));
        defer api.maple_message_free(msg);
        if (api.maple_message_kind(msg) != kind or api.maple_message_len(msg) != count) return error.InvalidEnvelope;
        try checked(api.maple_send(right, kind, api.maple_message_data(msg), count));
        var echo: ?*api.maple_message = null;
        try checked(api.maple_recv(left, 5000, &echo));
        defer api.maple_message_free(echo);
        if (api.maple_message_len(echo) != count or !std.mem.eql(u8, api.maple_message_data(echo)[0..count], data[0..count])) return error.BadPayload;
    }
    std.debug.print("ABI {d}, stream={}, {d} round trips passed\n", .{ api.MAPLE_ABI_VERSION, stream, config.ring_capacity + 1 });
}

pub fn main() !void {
    if (api.maple_abi_version() != api.MAPLE_ABI_VERSION) return error.IncompatibleMiddleware;
    try roundTrip(false);
    try roundTrip(true);
}
