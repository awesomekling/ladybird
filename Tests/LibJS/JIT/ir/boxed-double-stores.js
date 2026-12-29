// Boxing can move past the bounds check when only the store needs it.
function copyDoubles(input, output) {
    for (let i = 0; i < input.length; ++i) output[i + 1] = input[i];
}

const input = new Float64Array([0.75, -0, 0, NaN, 1, -2147483648, 2147483648, Infinity]);
const output = Array(input.length + 1).fill(0.5);
jit.prepare(copyDoubles);
for (let i = 0; i < 10; ++i) copyDoubles(input, output);
jit.compile(copyDoubles);

// CHECK-FUNCTION: copyDoubles
// CHECK-PASS: frame initialization
// CHECK: [[VALUE:v[0-9]+]]:float64 = LoadElementAt TypedArray(Float64)
// CHECK-NEXT: CheckBounds ([[INDEX:v[0-9]+]],
// CHECK-NEXT: StoreBoxedDoubleElement ({{v[0-9]+}}, [[INDEX]], [[VALUE]],
// CHECK-COUNT-0: BoxFloat64

// The shorter destination forces the exit to recover the value being stored.
output.fill(0.5);
for (const array of [output, [0.5]]) {
    copyDoubles(input, array);
    for (let i = 0; i < input.length; ++i) {
        if (!Object.is(input[i], array[i + 1])) throw new Error("Wrong value after copying");
    }
}

function copyAndReturn(input, output, i) {
    const value = input[i];
    output[i] = value;
    return value;
}

jit.prepare(copyAndReturn);
for (let i = 0; i < 10; ++i) copyAndReturn(input, output, 0);
jit.compile(copyAndReturn);

// CHECK-FUNCTION: copyAndReturn
// CHECK-PASS: frame initialization
// CHECK: [[BOX:v[0-9]+]] = BoxFloat64
// CHECK: StoreElementAt Packed ({{v[0-9]+}}, {{v[0-9]+}}, [[BOX]],
// CHECK: Return ([[BOX]])
