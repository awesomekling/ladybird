function subtract(x) {
    return (0 - (x | 0)) | 0;
}
function multiply(x) {
    return Math.imul(x, -1);
}
function checked(x) {
    return 0 - x;
}
for (const f of [subtract, multiply, checked]) {
    jit.prepare(f);
    for (let i = 1; i <= 10; ++i) f(i);
    jit.compile(f);
    if (f(42) !== -42 || !Object.is(f(0), 0)) throw new Error("negation");
    const expected = f === checked ? 2147483648 : -2147483648;
    if (f(-2147483648) !== expected) throw new Error("overflow");
}

// CHECK-FUNCTION: subtract
// CHECK-PASS: simplification
// CHECK: Int32WrappingNegate

// CHECK-FUNCTION: multiply
// CHECK-PASS: simplification
// CHECK: Int32WrappingNegate

// CHECK-FUNCTION: checked
// CHECK-PASS: simplification
// CHECK: Int32Sub
