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
