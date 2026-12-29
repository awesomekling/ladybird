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
// CHECK: StoreElementAtOffset TypedArray(Int32) IndexPlusBytes(400)

// The index is in bounds, but zero-extending a negative counter before
// adding the displacement would address an entirely different element.
function negativeBase() {
    let sum = 0;
    let i = -4;
    do {
        sum += heap[i + 4];
        ++i;
    } while (i < 12);
    return sum;
}
jit.prepare(negativeBase);
for (let k = 0; k < 10; ++k) negativeBase();
jit.compile(negativeBase);
heap[0] = 9;
heap[15] = 11;
if (negativeBase() !== 20) throw new Error("wrong element");
heap.fill(0, 0, 16);

// CHECK-FUNCTION: negativeBase
// CHECK-PASS: bounds check elimination
// CHECK: loop:
// CHECK-NOT: CheckBounds
// CHECK: LoadElementAt TypedArray(Int32)

// Check the whole span at the first access, even for wrapping additions.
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
if (inside(4093) !== 0 || inside(-1) !== 0) throw new Error("outside the span");

// CHECK-FUNCTION: inside
// CHECK-PASS: bounds check elimination
// CHECK: CheckBounds ({{v[0-9]+}}, #i32:4093)
// CHECK-COUNT-1: CheckBounds

// CHECK-FUNCTION: below
// CHECK-PASS: bounds check elimination
// CHECK: CheckBounds
// CHECK: CheckBounds

// Use the tighter count even across different views. If the second
// access misses, resume before the first one and update exactly once.
const small = new Int32Array(17);
function updateThenRead(i) {
    i |= 0;
    heap[i] = (heap[i] + 1) | 0;
    return small[(i + 2) | 0];
}
jit.prepare(updateThenRead);
for (let i = 0; i < 10; ++i) updateThenRead(i);
jit.compile(updateThenRead);
if (updateThenRead(14) !== 0 || updateThenRead(15) !== undefined || heap[15] !== 1) throw new Error("wrong update");

// CHECK-FUNCTION: updateThenRead
// CHECK-PASS: bounds check elimination
// CHECK: CheckBounds ({{v[0-9]+}}, #i32:15)
// CHECK: StoreElementAt
// CHECK: LoadElementAtOffset TypedArray(Int32) IndexPlusBytes(8)
// CHECK-COUNT-1: CheckBounds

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

for (const f of [byteOffsets, belowBytes, separatePaths]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(i);
    jit.compile(f);
}
if (byteOffsets(4092 * 4 + 3) !== 11 || !Number.isNaN(belowBytes(-1))) throw new Error("wrong byte range");
if (separatePaths(4095 * 4) !== undefined) throw new Error("missing bounds check");

// CHECK-FUNCTION: byteOffsets
// CHECK-PASS: bounds check elimination
// CHECK: CheckBounds ({{v[0-9]+}}, #i32:4093)
// CHECK: LoadElementAtOffset TypedArray(Int32) IndexPlusBytes(12)
// CHECK-COUNT-1: CheckBounds

// CHECK-FUNCTION: belowBytes
// CHECK-PASS: bounds check elimination
// CHECK-COUNT-2: CheckBounds

// CHECK-FUNCTION: separatePaths
// CHECK-PASS: bounds check elimination
// CHECK-COUNT-2: CheckBounds

// Check the base of a pixel against the space for complete pixels.
function pixel(a, i) {
    const j = i * 4;
    return a[j] + a[j + 1] + a[j + 2] + a[j + 3];
}

// The last access may be skipped. The first element can then be read
// without requiring space for the rest of the pixel.
function conditionalPixel(a, i, all) {
    const j = i << 2;
    const first = a[j];
    return all ? first + a[j + 3] : first;
}

const pixels = [1, 2, 4, 8, 16];
jit.prepare(pixel);
jit.prepare(conditionalPixel);
for (let i = 0; i < 10; ++i) {
    pixel(pixels, 0);
    conditionalPixel(pixels, 0, !!(i & 1));
}
jit.compile(pixel);
jit.compile(conditionalPixel);
if (pixel(pixels, 0) !== 15 || !Number.isNaN(pixel(pixels, 1)) || conditionalPixel(pixels, 1, false) !== 16)
    throw new Error("wrong pixel range");

// CHECK-FUNCTION: pixel
// CHECK-PASS: bounds check elimination
// CHECK: [[BASE:v[0-9]+]]:int32 = Int32Mul
// CHECK: [[LIMIT:v[0-9]+]]:int32 = Int32BitwiseAnd ({{v[0-9]+}}, #i32:-4)
// CHECK: CheckBounds ([[BASE]], [[LIMIT]])
// CHECK-COUNT-1: CheckBounds
// CHECK-PASS: frame initialization
// CHECK: LoadElementAtOffset Packed IndexPlusBytes(8)
// CHECK: LoadElementAtOffset Packed IndexPlusBytes(16)
// CHECK: LoadElementAtOffset Packed IndexPlusBytes(24)

// CHECK-FUNCTION: conditionalPixel
// CHECK-PASS: bounds check elimination
// CHECK-NOT: Int32BitwiseAnd
// CHECK-COUNT-2: CheckBounds

function writePair(a, i, v) {
    const j = i << 1;
    a[j] = v;
    a[j + 1] = v;
}

jit.prepare(writePair);
for (let i = 0; i < 10; ++i) writePair(pixels, 0, i);
jit.compile(writePair);
writePair(pixels, 0, null);
if (pixels[0] !== null || pixels[1] !== null || pixels[2] !== 4) throw new Error("wrong pair");

// CHECK-FUNCTION: writePair
// CHECK-PASS: frame initialization
// CHECK: [[BASE:v[0-9]+]]:int32 = Int32LeftShift
// CHECK: StoreElementAt Packed ({{v[0-9]+}}, [[BASE]],
// CHECK-NOT: Int32WrappingAdd
// CHECK: StoreElementAtOffset Packed IndexPlusBytes(8) ({{v[0-9]+}}, [[BASE]],

// Even if the shift wraps, the last element of a group still fits in
// int32. The first element of the next group may not.
function lastInGroup(i) {
    return (i << 2) + 3;
}
function nextGroup(i) {
    return (i << 2) + 4;
}

for (const f of [lastInGroup, nextGroup]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(i);
    jit.compile(f);
}
if (
    lastInGroup(0x1fffffff) !== 2147483647 ||
    lastInGroup(0x20000000) !== -2147483645 ||
    nextGroup(0x1fffffff) !== 2147483648
)
    throw new Error("wrong group boundary");

// CHECK-FUNCTION: lastInGroup
// CHECK-PASS: bounds check elimination
// CHECK: Int32WrappingAdd

// CHECK-FUNCTION: nextGroup
// CHECK-PASS: bounds check elimination
// CHECK: Int32Add

// The counter can reach 13 on the final, failed test. The loop's store
// is in bounds, but the load after the loop still needs its check.
const data = new Int32Array(64);
function lastCounter(start) {
    let i = start & 1;
    for (; i < 10; i += 4) data[i + 8] = i;
    return data[i + 51];
}
jit.prepare(lastCounter);
for (let k = 0; k < 10; ++k) lastCounter(0);
jit.compile(lastCounter);
if (lastCounter(0) !== 0 || data[16] !== 8 || lastCounter(1) !== undefined || data[17] !== 9)
    throw new Error("wrong final counter");

// CHECK-FUNCTION: lastCounter
// CHECK-PASS: bounds check elimination
// CHECK: loop:
// CHECK: CheckBounds ({{v[0-9]+}}, #i32:64)
// CHECK: LoadElementAt TypedArray(Int32)
// CHECK-NOT: CheckBounds
// CHECK: StoreElementAtOffset TypedArray(Int32) IndexPlusBytes(32)

// An unaligned base can still reach the last word. On a failed entry
// check the interpreter must run the whole loop, including partial stores.
const words = new Int32Array(64);
function storeWords(base) {
    let i = 0;
    do {
        words[(base + (i << 2)) >> 2] = i + 1;
        i = (i + 1) | 0;
    } while (i !== 8);
}

jit.prepare(storeWords);
for (let i = 0; i < 10; ++i) storeWords(i);
jit.compile(storeWords);
storeWords(227);
if (words[56] !== 1 || words[63] !== 8) throw new Error("unaligned base");
storeWords(228);
if (words[57] !== 1 || words[63] !== 7) throw new Error("partial store at end");
storeWords(-1);
if (words[0] !== 2 || words[6] !== 8) throw new Error("partial store at start");

// CHECK-FUNCTION: storeWords
// CHECK-PASS: bounds check elimination
// CHECK: [[BASE:v[0-9]+]]:int32 = Int32RightShift ({{v[0-9]+}}, #i32:2)
// CHECK: [[CHECKED:v[0-9]+]]:int32 = CheckBounds ([[BASE]], #i32:57)
// CHECK: loop:
// CHECK-NOT: CheckBounds
// CHECK: [[INDEX:v[0-9]+]]:int32 = Int32WrappingAdd ([[CHECKED]],
// CHECK: StoreElementAt TypedArray(Int32) ({{v[0-9]+}}, [[INDEX]],

// The base and the shifted counter can each fit but their sum can wrap.
function wrappingIndex(base) {
    let i = 0;
    do {
        words[(base + (i << 26)) >> 26] = i + 1;
        i = (i + 1) | 0;
    } while (i !== 8);
}

jit.prepare(wrappingIndex);
for (let i = 0; i < 10; ++i) wrappingIndex(i);
jit.compile(wrappingIndex);
wrappingIndex(30 << 26);
if (words[31] !== 2 || words[32] !== 0) throw new Error("wrapped byte index");

// CHECK-FUNCTION: wrappingIndex
// CHECK-PASS: bounds check elimination
// CHECK: loop:
// CHECK: [[WRAPPED:v[0-9]+]]:int32 = Int32RightShift ({{v[0-9]+}}, #i32:26)
// CHECK: CheckBounds ([[WRAPPED]], #i32:64)
