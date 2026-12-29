// Commutative int32 operations take their constant operands on the right, where code generation uses them as
// immediates, like the constant bases of asm.js heap accesses.

function offset(i) {
    i = i | 0;
    return ((57352 + (i << 2)) | 0) & (3 * i);
}
jit.prepare(offset);
for (let k = 0; k < 10; ++k) offset(k);
jit.compile(offset);

// CHECK-FUNCTION: offset
// CHECK-PASS: graph building
// CHECK: Int32Add (#i32:57352,
// CHECK-PASS: simplification
// CHECK: Int32WrappingAdd ({{v[0-9]+}}, #i32:57352)
// CHECK: Int32Mul ({{v[0-9]+}}, #i32:3)

// Comparisons that return a boolean can also use an immediate. Swap
// the direction of ordered comparisons along with their operands.
function below(x) {
    return 17 > x;
}

function atLeastHalf(x) {
    return 0.5 <= x;
}

function notNull(x) {
    return null !== x;
}

const comparisons = [below, atLeastHalf, notNull];
for (const f of comparisons) jit.prepare(f);
for (let i = 0; i < 16; ++i) {
    below(i);
    atLeastHalf(i / 4);
    notNull({});
}
for (const f of comparisons) jit.compile(f);

// CHECK-FUNCTION: below
// CHECK-PASS: frame initialization
// CHECK: Int32LessThan ({{v[0-9]+}}, #i32:17)

// CHECK-FUNCTION: atLeastHalf
// CHECK-PASS: frame initialization
// CHECK: Float64GreaterThanEquals ({{v[0-9]+}}, #0x3fe0000000000000)

// CHECK-FUNCTION: notNull
// CHECK-PASS: frame initialization
// CHECK: TaggedNotEquals ({{v[0-9]+}}, #null)

if (!below(16) || below(17) || !atLeastHalf(0.5) || atLeastHalf(NaN)) throw new Error("swapped comparison");
if (notNull(null) || !notNull(undefined)) throw new Error("tagged equality");
