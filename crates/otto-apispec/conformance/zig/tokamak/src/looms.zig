const tk = @import("tokamak");

const Kind = enum { hand, power };
const Thread = struct { colour: []const u8, metres: f64 };
const Loom = struct { id: u32, name: []const u8, kind: Kind, threads: []const Thread, note: ?[]const u8 = null };
const Filter = struct { page: u32 = 1, name: ?[]const u8 = null };
const Rename = struct { name: []const u8 };

pub fn @"GET /looms?"(filter: Filter) []const Loom {
    return if (filter.page > 1 or filter.name != null) &.{} else &.{sample};
}

pub fn @"POST /looms"(res: *tk.Response, loom: Loom) Loom {
    res.status = 201;
    return loom;
}

pub fn @"GET /looms/:id"(id: u32) !Loom {
    return if (id == 0) error.NotFound else sample;
}

pub fn @"PUT /looms/:id"(id: u32, loom: Loom) Loom {
    var saved = loom;
    saved.id = id;
    return saved;
}

pub fn @"PATCH /looms/:id/name"(_: u32, change: Rename) Rename {
    return change;
}

pub fn @"DELETE /looms/:id"(_: u32) void {}

const sample: Loom = .{ .id = 1, .name = "Jenny", .kind = .hand, .threads = &.{.{ .colour = "red", .metres = 2.5 }} };
