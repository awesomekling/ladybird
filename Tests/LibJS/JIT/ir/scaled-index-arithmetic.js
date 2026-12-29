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

// One check covers both endpoints at nonnegative offsets. The access
// in between can use a displacement from the first checked index.
function shifted(i) {
    i |= 0;
    const sum = heap[i >> 2] + heap[(i + 16) >> 2];
    heap[(i + 12) >> 2] += sum;
    return heap[(i + 12) >> 2];
}

function backwards(i) {
    i |= 0;
    return (heap[i] + heap[i - 4] + heap[i - 3]) | 0;
}

function negativeBase(i) {
    i |= 0;
    return (heap[i + 1] + heap[i + 5] + heap[i + 2]) | 0;
}

for (const f of [shifted, backwards, negativeBase]) {
    jit.prepare(f);
    for (let i = 12; i < 32; ++i) f(i);
    jit.compile(f);
}
heap.set([1, 2, 3, 4, 5]);
if (backwards(4) !== 8 || negativeBase(-1) !== 8 || shifted(3) !== 10 || heap[3] !== 10)
    throw new Error("displaced element");
if (shifted(16384) !== undefined || backwards(0) !== 0) throw new Error("missing bounds check");

// CHECK-FUNCTION: shifted
// CHECK-PASS: frame initialization
// CHECK: [[INDEX:v[0-9]+]]:int32 = Int32RightShift
// CHECK: CheckBounds ([[INDEX]], #i32:4092)
// CHECK-COUNT-1: CheckBounds
// CHECK: LoadElementAtOffset TypedArray(Int32) IndexPlusBytes(16) ({{v[0-9]+}}, [[INDEX]],
// CHECK: LoadElementAtOffset TypedArray(Int32) IndexPlusBytes(12) ({{v[0-9]+}}, [[INDEX]],
// CHECK: StoreElementAtOffset TypedArray(Int32) IndexPlusBytes(12) ({{v[0-9]+}}, [[INDEX]],

// CHECK-FUNCTION: backwards
// CHECK-PASS: frame initialization
// CHECK: LoadElementAtOffset TypedArray(Int32) IndexPlusBytes(-12)

// CHECK-FUNCTION: negativeBase
// CHECK-PASS: frame initialization
// CHECK-NOT: LoadElementAtOffset
// CHECK: Return

// LICM puts all three bounds checks before the loop. Both displaced
// accesses can use the first index, including on subsequent iterations.
function accumulate(i, n) {
    i |= 0;
    for (let j = 0; j < n; ++j) {
        heap[i] += j;
        heap[i + 1] += j;
        heap[i + 2] += j;
    }
}

jit.prepare(accumulate);
for (let i = 0; i < 16; ++i) accumulate(i, 8);
jit.compile(accumulate);

// CHECK-FUNCTION: accumulate
// CHECK-PASS: frame initialization
// CHECK: CheckBounds ([[BASE:v[0-9]+]], #i32:4094)
// CHECK: loop:
// CHECK: StoreElementAtOffset TypedArray(Int32) IndexPlusBytes(4) ({{v[0-9]+}}, [[BASE]],
// CHECK: StoreElementAtOffset TypedArray(Int32) IndexPlusBytes(8) ({{v[0-9]+}}, [[BASE]],

heap.fill(0);
accumulate(4093, 4);
accumulate(4094, 3);
if (heap[4093] !== 6 || heap[4094] !== 9 || heap[4095] !== 9) throw new Error("displaced stores");
