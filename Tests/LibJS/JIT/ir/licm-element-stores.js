// Stores of typed array elements change no other elements, and filling holes of holey elements changes nothing about
// packed elements, so the checks, counts and elements of packed arrays and typed arrays that a loop reads but does not
// store leave the loop.

function scale(factors, values, count) {
    for (let i = 0; i < count; i++) values[i] = values[i] * factors[0];
}
jit.prepare(scale);
for (let i = 0; i < 10; ++i) scale([2], new Float64Array(4), 4);
jit.compile(scale);

// CHECK-FUNCTION: scale
// CHECK-PASS: loop invariant code motion
// CHECK: LoadTypedArrayLength
// CHECK: CheckElements Packed
// CHECK: LoadElementsCapacity Packed
// CHECK: LoadElementAt Packed
// CHECK: loop:
// CHECK-NOT: CheckElements
// CHECK-NOT: LoadElementAt Packed
// CHECK: StoreElementAt TypedArray(Float64)

function fill(source, target, count) {
    for (let i = 0; i < count; i++) target[i] = source[i];
}
jit.prepare(fill);
for (let i = 0; i < 10; ++i) fill([1, 2, 3, 4], new Array(4), 4);
jit.compile(fill);

// CHECK-FUNCTION: fill
// CHECK-PASS: loop invariant code motion
// CHECK: CheckElements Packed
// CHECK: LoadElementsCapacity Packed
// CHECK: loop:
// CHECK-NOT: CheckElements Packed
// CHECK-NOT: LoadElementsCapacity Packed
// CHECK: CallStoreHoleyElement
