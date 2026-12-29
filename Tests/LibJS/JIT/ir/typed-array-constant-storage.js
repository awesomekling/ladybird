// Code that knows a typed array of a fixed length depends on its data staying where it is, so its accesses load and
// check nothing but the index, and views of one buffer share a data address. Detaching the buffer discards the code.

let buffer = new ArrayBuffer(64);
let integers = new Int32Array(buffer);
let words = new Uint16Array(buffer);
function access(index) {
    let value = integers[index];
    words[index] = value;
    return value;
}
function wordCount() {
    return words.length;
}
jit.prepare(wordCount);
for (let i = 0; i < 40; ++i) wordCount();
jit.compile(wordCount);
if (wordCount() !== 32) throw new Error("wrong view length");

// CHECK-FUNCTION: wordCount
// CHECK-PASS: dead code elimination
// CHECK-COUNT-0: LoadTypedArrayLength
// CHECK: Return (#32)

jit.prepare(access);
for (let i = 0; i < 40; ++i) access(i & 15);
jit.compile(access);
integers[3] = 42;
if (access(3) !== 42) throw new Error("wrong element");
let moved = buffer.transfer();
if (access(3) !== undefined) throw new Error("read detached storage");
if (wordCount() !== 0) throw new Error("stale view length after detaching");

// CHECK-FUNCTION: access
// CHECK-PASS: dead code elimination
// CHECK-NOT: LoadTypedArrayDataOffset
// CHECK-NOT: CheckTypedArrayStorage
// CHECK: [[DATA:v[0-9]+]]:pointer = TypedArrayDataAddress (#pointer:
// CHECK-NOT: TypedArrayDataAddress
// CHECK: LoadElementAt TypedArray(Int32) ([[DATA]],
// CHECK-NOT: TypedArrayDataAddress
// CHECK: StoreElementAt TypedArray(Uint16) ([[DATA]],
