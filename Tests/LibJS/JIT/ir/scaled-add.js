// The two operations can combine only when the addition wraps and the shift has no other use.
function scaled(index, base) {
    base |= 0;
    return (base + (index << 2)) | 0;
}
function withOffset(index) {
    return ((index << 35) + -16) | 0;
}
function checked(index, base) {
    base |= 0;
    return (index << 1) + base;
}
function shared(index, base) {
    base |= 0;
    const shifted = index << 2;
    return (shifted + base) ^ shifted;
}
for (const f of [scaled, withOffset, checked, shared]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(i, 5);
    jit.compile(f);
}

// CHECK-FUNCTION: scaled
// CHECK-PASS: frame initialization
// CHECK-COUNT-0: Int32LeftShift
// CHECK: Int32ScaledAdd 2

// CHECK-FUNCTION: withOffset
// CHECK-PASS: frame initialization
// CHECK: Int32ScaledAdd 3 ({{v[0-9]+}}, #i32:-16)

// CHECK-FUNCTION: checked
// CHECK-PASS: frame initialization
// CHECK: Int32LeftShift
// CHECK: Int32Add

// CHECK-FUNCTION: shared
// CHECK-PASS: frame initialization
// CHECK: [[SHIFT:v[0-9]+]]:int32 = Int32LeftShift
// CHECK: Int32WrappingAdd ([[SHIFT]],
// CHECK: Int32BitwiseXor ({{v[0-9]+}}, [[SHIFT]])

if (scaled(536870911, 7) !== -2147483645 || withOffset(-1) !== -24) throw new Error("scaled add");
if (checked(1073741823, 5) !== 2147483651 || shared(2, 8) !== 24) throw new Error("checked or shared");
