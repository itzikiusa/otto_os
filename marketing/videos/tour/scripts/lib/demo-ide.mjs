// The IDE chapters' fictional projects (0.7.0): a Zig engine with three test
// suites (Debug All Tests as steps, the trust notice for zls), a polyglot
// storefront (Kotlin, C#, Vue, C++), and an ML notebook on a real ipykernel in
// its own .venv (uv, a throwaway cache under the tour's .cache). Everything is
// written under the capture's temp HOME.
import { execFileSync } from 'node:child_process';
import { mkdirSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';

function put(root, files) {
  for (const [rel, text] of Object.entries(files)) {
    mkdirSync(dirname(join(root, rel)), { recursive: true });
    writeFileSync(join(root, rel), text);
  }
}

function git(dir, home, ...args) {
  execFileSync('git', args, { cwd: dir, env: { ...process.env, HOME: home, GIT_CONFIG_NOSYSTEM: '1' }, stdio: 'ignore' });
}

function commit(dir, home) {
  git(dir, home, 'init', '-q', '-b', 'main');
  git(dir, home, 'add', '-A');
  git(dir, home, '-c', 'user.name=Maya Chen', '-c', 'user.email=maya@example.com', 'commit', '-q', '-m', 'Initial import');
}

/** A Zig 0.14 project with three suites wired into `zig build test` (one failing test). */
export function buildEngine(dir, home) {
  put(dir, {
    'build.zig': `const std = @import("std");

// Three test suites: the fee library, the payout tool and the edge cases.
pub fn build(b: *std.Build) void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});
    const fees = b.addModule("fees", .{ .root_source_file = b.path("src/fees.zig"), .target = target });
    const exe = b.addExecutable(.{
        .name = "payouts",
        .root_module = b.createModule(.{
            .root_source_file = b.path("src/main.zig"),
            .target = target,
            .optimize = optimize,
            .imports = &.{.{ .name = "fees", .module = fees }},
        }),
    });
    b.installArtifact(exe);
    const edge = b.createModule(.{
        .root_source_file = b.path("src/edge.zig"),
        .target = target,
        .optimize = optimize,
        .imports = &.{.{ .name = "fees", .module = fees }},
    });
    const test_step = b.step("test", "Run tests");
    for ([_]*std.Build.Module{ fees, exe.root_module, edge }) |m| {
        const t = b.addTest(.{ .root_module = m });
        test_step.dependOn(&b.addRunArtifact(t).step);
    }
}
`,
    'src/fees.zig': `const std = @import("std");

/// Platform fee in cents: 2.9 % plus 30 cents.
pub fn platformFee(cents: u64) u64 {
    const pct = cents * 29 / 1000;
    return pct + 30;
}

test "fee on a small order" {
    try std.testing.expectEqual(@as(u64, 59), platformFee(1000));
}

test "fee on a large order" {
    try std.testing.expectEqual(@as(u64, 2930), platformFee(100_000));
}
`,
    'src/edge.zig': `const std = @import("std");
const fees = @import("fees");

test "zero order pays the fixed fee" {
    try std.testing.expectEqual(@as(u64, 30), fees.platformFee(0));
}

test "fee rounds to the nearest cent" {
    const got = fees.platformFee(1050);
    try std.testing.expectEqual(@as(u64, 61), got);
}
`,
    'src/main.zig': `const std = @import("std");
const fees = @import("fees");

pub fn main() void {
    std.debug.print("fee: {d}\\n", .{fees.platformFee(4200)});
}

test "payout keeps the fee" {
    try std.testing.expect(fees.platformFee(4200) < 4200);
}
`,
    '.gitignore': '.zig-cache/\nzig-out/\n',
  });
  commit(dir, home);
  return dir;
}

/** One small file per language family, each with its build file. */
export function buildPolyglot(dir, home) {
  put(dir, {
    'pricing-kt/settings.gradle.kts': 'rootProject.name = "pricing"\n',
    'pricing-kt/build.gradle.kts': 'plugins {\n    kotlin("jvm") version "2.2.0"\n}\n\nrepositories { mavenCentral() }\n\ndependencies {\n    testImplementation(kotlin("test"))\n}\n',
    'pricing-kt/src/main/kotlin/acme/Pricing.kt': `package acme

data class LineItem(val sku: String, val cents: Long, val qty: Int)

/** Sums a cart and applies the regional tax rate in basis points. */
fun total(items: List<LineItem>, taxBps: Int = 2000): Long {
    val net = items.sumOf { it.cents * it.qty }
    return (net * (10_000 + taxBps) + 5_000) / 10_000
}
`,
    'Refunds/Refunds.csproj': '<Project Sdk="Microsoft.NET.Sdk">\n  <PropertyGroup>\n    <TargetFramework>net10.0</TargetFramework>\n    <Nullable>enable</Nullable>\n  </PropertyGroup>\n</Project>\n',
    'Refunds/RefundPolicy.cs': `namespace Acme.Refunds;

public sealed record Refund(string OrderId, long Cents, bool Damaged);

public static class RefundPolicy
{
    // Damaged orders refund instantly to store credit; the rest go to review.
    public static bool IsInstant(Refund r) => r.Damaged && r.Cents <= 50_000;
}
`,
    'storefront-vue/package.json': '{\n  "name": "storefront",\n  "private": true,\n  "dependencies": { "vue": "^3.5.0" }\n}\n',
    'storefront-vue/tsconfig.json': '{ "compilerOptions": { "strict": true, "module": "esnext", "moduleResolution": "bundler" } }\n',
    'storefront-vue/src/CartTotal.vue': `<script setup lang="ts">
import { computed } from 'vue';

const props = defineProps<{ items: { cents: number; qty: number }[] }>();
const total = computed(() => props.items.reduce((s, i) => s + i.cents * i.qty, 0) / 100);
</script>

<template>
  <p class="total">Total: {{ total.toFixed(2) }}</p>
</template>
`,
    'native-fees/CMakeLists.txt': 'cmake_minimum_required(VERSION 3.20)\nproject(fees CXX)\nset(CMAKE_CXX_STANDARD 20)\nadd_executable(fees src/fees.cpp)\n',
    'native-fees/src/fees.cpp': `#include <cstdint>
#include <iostream>

// Platform fee in cents: 2.9 % plus 30 cents.
constexpr std::int64_t platform_fee(std::int64_t cents) {
    return cents * 29 / 1000 + 30;
}

int main() {
    std::cout << "fee: " << platform_fee(4200) << "\\n";
}
`,
  });
  commit(dir, home);
  return dir;
}

/** A forecasting notebook on a real ipykernel (.venv built with uv). */
export function buildNotebook(dir, home, { uv, python, cache }) {
  const cell = (cell_type, source, extra = {}) => ({ cell_type, metadata: {}, source, ...(cell_type === 'code' ? { execution_count: null, outputs: [] } : {}), ...extra });
  const nb = {
    nbformat: 4,
    nbformat_minor: 5,
    metadata: { kernelspec: { name: 'python3', display_name: 'Python 3', language: 'python' }, language_info: { name: 'python' } },
    cells: [
      cell('markdown', ['# Weekly order forecast\n', 'A seasonal baseline for the Acme storefront.']),
      cell('code', ['import numpy as np\n', 'import matplotlib.pyplot as plt\n', '\n', 'days = np.arange(56)\n', 'orders = 420 + 60 * np.sin(days / 7 * 2 * np.pi) + days * 1.8\n', 'print(f"mean {orders.mean():.0f} orders/day, peak {orders.max():.0f}")']),
      cell('code', ['plt.figure(figsize=(7, 3))\n', 'plt.plot(days, orders, label="orders")\n', 'plt.plot(days, np.convolve(orders, np.ones(7) / 7, mode="same"), label="7-day mean")\n', 'plt.legend(); plt.title("Orders per day"); plt.tight_layout()']),
      cell('code', ['%timeit np.convolve(orders, np.ones(7) / 7, mode="same")']),
    ],
  };
  put(dir, { 'notebooks/forecast.ipynb': JSON.stringify(nb, null, 1) + '\n', '.gitignore': '.venv/\n' });
  const env = { PATH: '/usr/bin:/bin', HOME: home, UV_CACHE_DIR: cache, UV_NO_CONFIG: '1', UV_PYTHON_DOWNLOADS: 'never' };
  execFileSync(uv, ['venv', '--quiet', '--python', python, join(dir, '.venv')], { env, stdio: 'inherit' });
  execFileSync(uv, ['pip', 'install', '--quiet', '--python', join(dir, '.venv/bin/python'), 'ipykernel', 'numpy', 'matplotlib'], { env, stdio: 'inherit' });
  // Matplotlib builds its font cache on first import: do it now, not on camera.
  execFileSync(join(dir, '.venv/bin/python'), ['-c', 'import matplotlib.pyplot'], { env: { ...env, MPLBACKEND: 'Agg' }, stdio: 'ignore' });
  commit(dir, home);
  return dir;
}

/** A Python file Opengrep's community rules flag (a hard-coded JWT secret, a bind to every interface). */
export const VULNERABLE_PY = `import socket

import jwt


def payout_token(seller: str) -> str:
    # Signs the payout link we email to sellers.
    return jwt.encode({"seller": seller}, "ledger-signing-key", algorithm="HS256")


def serve_metrics() -> socket.socket:
    sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    sock.bind(("0.0.0.0", 9100))
    return sock
`;
