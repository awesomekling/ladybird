// Both the var and the simple parameter are initialized before either closure can run.

function outer(parameter) {
    var top = 0;
    function store(value) {
        top = value;
        parameter = value;
    }
    return store;
}
const store = outer();
const other = outer();
jit.prepare(store);
for (let i = 0; i < 10; ++i) {
    store(i);
    other(i);
}
jit.compile(store);

// CHECK-FUNCTION: store
// CHECK-PASS: graph building
// CHECK-NOT: LoadEnvironmentBinding
// CHECK-NOT: BranchTaggedNotEquals
// CHECK-COUNT-2: StoreEnvironmentBinding
// CHECK-PASS: frame initialization
// CHECK-COUNT-2: StoreEnvironmentBinding

function testOverwrites() {
    var n = 0;
    function overwrite(x) {
        n = x | 0;
        n = (n + 8) | 0;
        n = (n + 8) | 0;
    }
    function overwriteAfterCheck(x, y) {
        n = x;
        n = (y + 1) | 0;
    }
    for (const f of [overwrite, overwriteAfterCheck]) {
        jit.prepare(f);
        for (let i = 0; i < 10; ++i) f(i, i);
        jit.compile(f);
    }

    overwrite(0x7ffffff8);
    if (n !== -0x7ffffff8) throw new Error("Wrong final binding");
    overwriteAfterCheck(41, { valueOf: () => n });
    if (n !== 42) throw new Error("An exit must expose the first store");
}
testOverwrites();

// CHECK-FUNCTION: overwrite
// CHECK-PASS: frame initialization
// CHECK: StoreEnvironmentBinding
// CHECK-NOT: StoreEnvironmentBinding

// CHECK-FUNCTION: overwriteAfterCheck
// CHECK-PASS: frame initialization
// CHECK: StoreEnvironmentBinding
// CHECK: CheckInt32
// CHECK: StoreEnvironmentBinding

function testCheckedBinding() {
    let saved = null;
    function remember(value) {
        const next = (value + 1) | 0;
        saved = value;
        return next;
    }
    function maybeChecked(value, increment) {
        let next = 0;
        if (increment) next = (value + 1) | 0;
        saved = value;
        return next;
    }

    for (const f of [remember, maybeChecked]) {
        jit.prepare(f);
        for (let i = 0; i < 16; ++i) f(i, !!(i & 1));
        jit.compile(f);
    }

    if (remember(7) !== 8 || saved !== 7) throw new Error("Wrong saved number");
    const object = {};
    if (maybeChecked(object, false) !== 0 || saved !== object) throw new Error("Wrong saved object");
}
testCheckedBinding();

// CHECK-FUNCTION: remember
// CHECK-PASS: refinement removal
// CHECK: CheckInt32 ([[VALUE:v[0-9]+]])
// CHECK: StoreEnvironmentBinding 0 ({{v[0-9]+}}, [[VALUE]]) number

// The unchecked path may store a cell and still needs a write barrier.
// CHECK-FUNCTION: maybeChecked
// CHECK-PASS: refinement removal
// CHECK: CheckInt32 ([[VALUE:v[0-9]+]])
// CHECK: StoreEnvironmentBinding 0 ({{v[0-9]+}}, [[VALUE]])
// CHECK-COUNT-0: StoreEnvironmentBinding {{.*}} number
