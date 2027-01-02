// OPTIONS: stress-osr
// Bounds checks of indices that a counted loop's induction variable keeps within the count go away. The counter that
// an on-stack replacement entry brings is checked against the loop's bound once where it enters instead.

const heap = new Int32Array(4096);
function fill(value) {
    value = value | 0;
    let i = 0;
    do {
        heap[(400 + (i << 2)) >> 2] = value;
        i = (i + 1) | 0;
    } while ((i | 0) != 1024);
}
jit.prepare(fill);
for (let k = 0; k < 10; ++k) fill(k);
jit.compile(fill);

// CHECK-FUNCTION: fill
// CHECK-PASS: loop invariant code motion
// CHECK: CheckBounds ({{v[0-9]+}}, #i32:4096)
// CHECK-PASS: bounds check elimination
// CHECK: CheckBounds ({{v[0-9]+}}, #i32:1024)
// CHECK: loop:
// CHECK-NOT: CheckBounds
// CHECK: StoreElementAt

// The first two accesses cover the offsets in between, even for wrapping additions.
function inside(i) {
    i |= 0;
    return (heap[i] + heap[(i + 3) | 0] + heap[(i + 1) | 0] + heap[(i + 2) | 0]) | 0;
}

// A check of i+1 alone still admits i = -1.
function below(i) {
    i |= 0;
    return heap[(i + 1) | 0] + heap[i];
}
jit.prepare(inside);
jit.prepare(below);
for (let i = 0; i < 10; ++i) {
    inside(i);
    below(i);
}
jit.compile(inside);
jit.compile(below);
heap.set([1, 2, 4, 8], 4092);
if (inside(4092) !== 15 || !Number.isNaN(below(-1))) throw new Error("wrong range");

// CHECK-FUNCTION: inside
// CHECK-PASS: bounds check elimination
// CHECK: CheckBounds
// CHECK: CheckBounds
// CHECK-NOT: CheckBounds
// CHECK: Return

// CHECK-FUNCTION: below
// CHECK-PASS: bounds check elimination
// CHECK: CheckBounds
// CHECK: CheckBounds

// A bound on a shifted index covers the whole group of bytes, even
// when the first byte isn't aligned. The last access is in a successor.
function byteOffsets(i) {
    i |= 0;
    const sum = (heap[i >> 2] + heap[(i + 12) >> 2]) | 0;
    if (i & 1) return (sum + heap[(i + 4) >>> 2]) | 0;
    return sum;
}

function belowBytes(i) {
    i |= 0;
    return heap[(i + 4) >> 2] + heap[i >> 2];
}

// A check in the other arm of the branch says nothing about this one.
function separatePaths(i) {
    i |= 0;
    if (i & 1) return heap[i >> 2] + heap[(i + 12) >> 2];
    return heap[(i + 4) >> 2];
}

// An index that is shifted first and then added to has the same base as one
// that is only shifted.
function elementOffsets(i) {
    const p = i >> 2;
    return heap[p] + heap[p + 3] + heap[p + 1] + heap[(i + 8) >> 2];
}

for (const f of [byteOffsets, belowBytes, separatePaths, elementOffsets]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(i);
    jit.compile(f);
}
if (byteOffsets(4092 * 4 + 3) !== 11 || !Number.isNaN(belowBytes(-1))) throw new Error("wrong byte range");
if (separatePaths(4095 * 4) !== undefined) throw new Error("missing bounds check");

// CHECK-FUNCTION: byteOffsets
// CHECK-PASS: bounds check elimination
// CHECK-COUNT-2: CheckBounds

// CHECK-FUNCTION: belowBytes
// CHECK-PASS: bounds check elimination
// CHECK-COUNT-2: CheckBounds

// CHECK-FUNCTION: separatePaths
// CHECK-PASS: bounds check elimination
// CHECK-COUNT-3: CheckBounds

// CHECK-FUNCTION: elementOffsets
// CHECK-PASS: bounds check elimination
// CHECK-COUNT-2: CheckBounds

// The four components of a pixel need one check, of the first one against the
// count of whole pixels.
function pixel(a, i) {
    const j = i * 4;
    return a[j] + a[j + 1] + a[j + 2] + a[j + 3];
}

// The first component can be read without the last one, which needs no space
// then.
function conditionalPixel(a, i, all) {
    const j = i << 2;
    const first = a[j];
    return all ? first + a[j + 3] : first;
}

const pixels = [1, 2, 4, 8, 16];
for (const f of [pixel, conditionalPixel]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(pixels, 0, !!(i & 1));
    jit.compile(f);
}
if (pixel(pixels, 0) !== 15 || !Number.isNaN(pixel(pixels, 1))) throw new Error("wrong pixel");
if (conditionalPixel(pixels, 1, false) !== 16) throw new Error("wrong first component");

// CHECK-FUNCTION: pixel
// CHECK-PASS: bounds check elimination
// CHECK: [[BASE:v[0-9]+]]:int32 = Int32Mul
// CHECK: [[LIMIT:v[0-9]+]]:int32 = Int32BitwiseAnd ({{v[0-9]+}}, #i32:-4)
// CHECK: CheckBounds ([[BASE]], [[LIMIT]])
// CHECK-NOT: CheckBounds

// CHECK-FUNCTION: conditionalPixel
// CHECK-PASS: bounds check elimination
// CHECK-NOT: Int32BitwiseAnd
// CHECK-COUNT-2: CheckBounds

// Two adjacent elements do not need to be aligned like the components of a pixel.
function pairAt(values, i) {
    return values[i] + values[i + 1];
}
function conditionalPair(values, i, both) {
    const first = values[i];
    return both ? first + values[i + 1] : first;
}
function incrementFirst(values, i) {
    const j = i + 1;
    return values[i] + values[j];
}
function otherArray(values, i, other) {
    return values[i] + other[i + 1];
}
const samples = new Uint16Array([3, 5, 7, 9, 11]);
for (const f of [pairAt, conditionalPair, incrementFirst, otherArray]) {
    jit.prepare(f);
    for (let i = 0; i < 16; i++) f(samples, i % 4, f === otherArray ? samples : !!(i & 1));
    jit.compile(f);
}
if (pairAt(samples, 3) !== 20 || !Number.isNaN(pairAt(samples, 4))) throw Error("last pair");
if (!Number.isNaN(pairAt(new Uint16Array(), 0)) || !Number.isNaN(pairAt(samples, -1))) throw Error("out of bounds");
if (conditionalPair(samples, 4, false) !== 11 || !Number.isNaN(otherArray(samples, 1, new Uint16Array(2))))
    throw Error("separate checks");

// CHECK-FUNCTION: pairAt
// CHECK-PASS: bounds check elimination
// CHECK: [[N:v[0-9]+]]:int32 = LoadTypedArrayLength
// CHECK-NEXT: [[SHORTER:v[0-9]+]]:int32 = Int32WrappingSub ([[N]], #i32:1)
// CHECK-NEXT: [[LIMIT:v[0-9]+]]:int32 = Uint32Min ([[N]], [[SHORTER]])
// CHECK: CheckBounds ({{v[0-9]+}}, [[LIMIT]])
// CHECK: Int32WrappingAdd ({{v[0-9]+}}, #i32:1)
// CHECK-NOT: CheckBounds

// CHECK-FUNCTION: conditionalPair
// CHECK-PASS: bounds check elimination
// CHECK-COUNT-2: CheckBounds

// CHECK-FUNCTION: incrementFirst
// CHECK-PASS: bounds check elimination
// CHECK: Int32Add ({{v[0-9]+}}, #i32:1)
// CHECK-COUNT-1: CheckBounds

// CHECK-FUNCTION: otherArray
// CHECK-PASS: bounds check elimination
// CHECK-COUNT-2: CheckBounds
