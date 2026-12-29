function maskedFlags(x, y) {
    return (x < y) & (y < 7) & 1;
}
function asByte(x) {
    return (x >>> 24) & 255;
}
function lowByte(x) {
    return (x >>> 23) & 255;
}
function unsignedByte(a) {
    return a[0] & 255;
}
function signedByte(a) {
    return a[0] & 255;
}
for (const f of [maskedFlags, asByte, lowByte]) {
    jit.prepare(f);
    for (let i = 0; i < 32; ++i) f(i << 26, i);
    jit.compile(f);
}
const u = new Uint8Array([255]);
const s = new Int8Array([-1]);
for (const [f, a] of [
    [unsignedByte, u],
    [signedByte, s],
]) {
    jit.prepare(f);
    for (let i = 0; i < 32; ++i) f(a);
    jit.compile(f);
}
if (maskedFlags(1, 2) !== 1 || maskedFlags(1, 7) !== 0) throw new Error("comparison mask");
if (asByte(-1) !== 255 || lowByte(-1) !== 255) throw new Error("shift mask");
if (unsignedByte(u) !== 255 || signedByte(s) !== 255) throw new Error("load mask");

// CHECK-FUNCTION: maskedFlags
// CHECK-PASS: simplification
// CHECK-COUNT-1: Int32BitwiseAnd

// CHECK-FUNCTION: asByte
// CHECK-PASS: simplification
// CHECK-NOT: Int32BitwiseAnd
// CHECK: Return

// CHECK-FUNCTION: lowByte
// CHECK-PASS: simplification
// CHECK: Int32BitwiseAnd

// CHECK-FUNCTION: unsignedByte
// CHECK-PASS: simplification
// CHECK-NOT: Int32BitwiseAnd
// CHECK: Return

// CHECK-FUNCTION: signedByte
// CHECK-PASS: simplification
// CHECK: Int32BitwiseAnd
