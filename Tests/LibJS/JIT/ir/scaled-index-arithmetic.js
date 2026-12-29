// The heap index arithmetic of asm.js code, `(base + (i << 2)) >> 2`, is `i + base / 4` where the range of `i` keeps the
// shift and the addition from overflowing and the base is a multiple of 4.

const heap = new Int32Array(4096);
function sum() {
    let i = 0;
    let total = 0;
    do {
        total = (total + heap[(400 + (i << 2)) >> 2]) | 0;
        i = (i + 1) | 0;
    } while ((i | 0) != 1024);
    return total;
}
jit.prepare(sum);
for (let k = 0; k < 10; ++k) sum();
jit.compile(sum);

// CHECK-FUNCTION: sum
// CHECK-PASS: loop invariant code motion
// CHECK: Int32RightShift
// CHECK-PASS: bounds check elimination
// CHECK-NOT: Int32RightShift
// CHECK: Int32WrappingAdd ({{v[0-9]+}}, #i32:100)

// A checked i >> 2 leaves enough room to add 12 before shifting.
// The offset must be aligned, even if i itself isn't.
function aligned(i) {
    i |= 0;
    return (heap[i >> 2] + heap[(i + 12) >> 2] + heap[(i - 4) >> 2]) | 0;
}
function unaligned(i) {
    i |= 0;
    return (heap[i >> 2] + heap[(i + 3) >> 2]) | 0;
}
function overflow(i) {
    i |= 0;
    const first = heap[i >> 2];
    return (first + ((i + 2147483644) >> 2)) | 0;
}

heap.set([1, 2, 3, 4, 5]);
for (const f of [aligned, unaligned, overflow]) {
    jit.prepare(f);
    for (let i = 12; i < 24; ++i) f(i);
    jit.compile(f);
}
if (aligned(7) !== 8 || unaligned(7) !== 5 || overflow(4) !== -536870910) throw new Error("shifted offsets");

// CHECK-FUNCTION: aligned
// CHECK-PASS: bounds check elimination
// CHECK: [[INDEX:v[0-9]+]]:int32 = Int32RightShift
// CHECK: Int32WrappingAdd ([[INDEX]], #i32:3)
// CHECK: Int32WrappingAdd ([[INDEX]], #i32:-1)

// CHECK-FUNCTION: unaligned
// CHECK-PASS: bounds check elimination
// CHECK-COUNT-2: Int32RightShift

// CHECK-FUNCTION: overflow
// CHECK-PASS: bounds check elimination
// CHECK-COUNT-2: Int32RightShift
