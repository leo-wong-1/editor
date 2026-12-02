const std = @import("std");

// TODO: keyword in a comment
/// Doc comment.
pub const Shape = union(enum) {
    circle: f64,
    square: struct { side: f64 },

    pub fn area(self: Shape) f64 {
        return switch (self) {
            .circle => |r| std.math.pi * r * r,
            .square => |s| s.side * s.side,
        };
    }
};

fn sum(comptime T: type, items: []const T) !T {
    var total: T = 0;
    for (items, 0..) |item, i| {
        if (i > 0x1F) return error.TooMany;
        total += item;
    }
    return total;
}

pub fn main() !void {
    const text = "hello\n";
    const multi =
        \\multi-line
        \\string
    ;
    std.debug.print("{s}{s} {d}\n", .{ text, multi, try sum(u32, &.{ 1, 2, 3 }) });
}

test "area" {
    try std.testing.expectEqual(@as(f64, 4), (Shape{ .square = .{ .side = 2 } }).area());
}
