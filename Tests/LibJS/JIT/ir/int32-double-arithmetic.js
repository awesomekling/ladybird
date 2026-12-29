// Sums of int32 values whose feedback saw results beyond the int32 range are double arithmetic, but where only ToInt32
// reads them, like stores to an Int32Array, they become wrapping int32 arithmetic: doubles hold such sums exactly.

const heap = new Int32Array(4);
function storeSum(a, b, c) {
    a = a | 0;
    b = b | 0;
    c = c | 0;
    heap[0] = a + b - c;
}
jit.prepare(storeSum);
for (let i = 0; i < 10; ++i) storeSum(0x7fffffff, 0x7fffffff, i);
jit.compile(storeSum);

// CHECK-FUNCTION: storeSum
// CHECK-PASS: graph building
// CHECK: Float64Add
// CHECK: Float64Sub
// CHECK: Float64ToInt32
// CHECK-PASS: dead code elimination
// CHECK: [[SUM:v[0-9]+]]:int32 = Int32WrappingAdd
// CHECK-NEXT: [[DIFFERENCE:v[0-9]+]]:int32 = Int32WrappingSub ([[SUM]],
// CHECK-NOT: Float64ToInt32
// CHECK: StoreElementAt TypedArray(Int32) ({{v[0-9]+}}, {{.*}}, [[DIFFERENCE]], {{.*}})

// The low 32 bits of a sum or difference are independent of the signedness of its operands.
function storeUnsignedSum(a, b, c) {
    heap[1] = (a >>> 0) + (b >>> 0) - (c | 0);
}
jit.prepare(storeUnsignedSum);
for (let i = 0; i < 10; ++i) storeUnsignedSum(-1, -2, i);
jit.compile(storeUnsignedSum);

// CHECK-FUNCTION: storeUnsignedSum
// CHECK-PASS: graph building
// CHECK: Uint32ToFloat64
// CHECK: Float64Add
// CHECK: Float64Sub
// CHECK-PASS: dead code elimination
// CHECK: Int32WrappingAdd
// CHECK-NEXT: {{v[0-9]+}}:int32 = Int32WrappingSub
// CHECK-NOT: Float64ToInt32
// CHECK: StoreElementAt TypedArray(Int32)

storeUnsignedSum(-1, -1, 0x7fffffff);
if (heap[1] !== 0x7fffffff) throw new Error("Wrong low word of unsigned sum");

// The load of the captured variable becomes a boxed int32 during check elimination.
function makeAdder() {
    let captured;
    return function addUnsignedConstant(x) {
        captured = x | 0;
        return (captured + 0xfffffffe) | 0;
    };
}
const addUnsignedConstant = makeAdder();
function addRoundedConstant(x) {
    return ((x | 0) + 0x20000000000000) | 0;
}
for (const f of [addUnsignedConstant, addRoundedConstant]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(i);
    jit.compile(f);
}

// CHECK-FUNCTION: addUnsignedConstant
// CHECK-PASS: dead code elimination
// CHECK: Int32WrappingAdd ({{v[0-9]+}}, #i32:-2)
// CHECK-NOT: Float64ToInt32

// CHECK-FUNCTION: addRoundedConstant
// CHECK-PASS: dead code elimination
// CHECK: Float64Add
// CHECK: Float64ToInt32

if (addUnsignedConstant(-0x80000000) !== 0x7ffffffe || addRoundedConstant(1) !== 0)
    throw new Error("Wrong low word after adding a constant");

// 0x01010100 has just 17 significant bits. Multiplying even a uint32 by it is exact.
function exactProduct(x) {
    return ((x >>> 0) * 0x01010100) | 0;
}
function roundedProduct(x) {
    return ((x >>> 0) * 0x200001) | 0;
}
function roundedSum(x) {
    return ((x | 0) * 0x1000000 + 1) | 0;
}
for (const f of [exactProduct, roundedProduct, roundedSum]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(0x7fffffff - i);
    jit.compile(f);
}

// CHECK-FUNCTION: exactProduct
// CHECK-PASS: dead code elimination
// CHECK: Int32WrappingMul ({{v[0-9]+}}, #i32:16843008)
// CHECK-NOT: Float64ToInt32

// A 22-bit factor can cause rounding, as can an addition after an exact product.
// CHECK-FUNCTION: roundedProduct
// CHECK-PASS: dead code elimination
// CHECK: Float64Mul
// CHECK: Float64ToInt32

// CHECK-FUNCTION: roundedSum
// CHECK-PASS: dead code elimination
// CHECK: Float64Mul
// CHECK: Float64Add
// CHECK: Float64ToInt32

if (exactProduct(-1) !== -16843008 || roundedProduct(-1) !== -2097152 || roundedSum(0x7fffffff) !== -16777216)
    throw new Error("Wrong low word of product");
