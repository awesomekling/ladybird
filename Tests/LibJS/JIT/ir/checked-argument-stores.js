// Sloppy functions keep the slots visible through their legacy arguments property in sync.
function coerceArguments(a, b) {
    a = a | 0;
    b = +b;
    return a ^ b;
}
function coerceDouble(a, b) {
    a = b * 0.5;
    a = a | 0;
    return a;
}
function copyArgument(a, b) {
    a = b | 0;
    return a;
}
for (const f of [coerceArguments, coerceDouble, copyArgument]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(i, i * 2);
    jit.compile(f);
}

// CHECK-FUNCTION: coerceArguments
// CHECK-PASS: graph building
// CHECK: CheckInt32Slot a0
// CHECK-NOT: StoreSlot
// CHECK: CheckInt32Slot a1
// CHECK-NOT: StoreSlot

// CHECK-FUNCTION: coerceDouble
// CHECK-PASS: graph building
// CHECK-COUNT-2: StoreSlot a0

// CHECK-FUNCTION: copyArgument
// CHECK-PASS: graph building
// CHECK: StoreSlot a0

if (coerceArguments(3.75, "1") !== 2 || coerceDouble(0, 3) !== 1 || copyArgument(0, 5) !== 5)
    throw new Error("Wrong argument conversion");
