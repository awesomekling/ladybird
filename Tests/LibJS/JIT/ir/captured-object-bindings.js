// A captured binding that held an object is checked against that object, which an uninitialized binding fails as well,
// so neither the read nor the later store needs to check that the binding is initialized.

function makeSwap() {
    function swap(next) {
        const previous = current;
        current = next;
        return previous;
    }
    let current = object;
    return swap;
}
const object = {};
const swap = makeSwap();
jit.prepare(swap);
for (let i = 0; i < 10; ++i) swap(object);
jit.compile(swap);
if (swap(1) !== object || swap(object) !== 1) throw new Error("stale binding");

// CHECK-FUNCTION: swap
// CHECK-PASS: graph building
// CHECK-NOT: CheckInitialized
// CHECK-COUNT-1: CheckValue
// CHECK-PASS: dead code elimination
// CHECK-COUNT-1: LoadEnvironmentBinding
// CHECK-NOT: BranchTaggedNotEquals
// CHECK: StoreEnvironmentBinding

// The own environment of a function is in front of the one of its closure, whose bindings are the same in each call.
// Its own bindings are not.
const table = { scale: 3 };
function makeScale() {
    const captured = table;
    return function scale(own) {
        const readOwn = () => own;
        return captured.scale * own.value + (readOwn() === own ? 1 : 0);
    };
}
const scale = makeScale();
jit.prepare(scale);
for (let i = 0; i < 10; ++i) scale({ value: i });
jit.compile(scale);
if (scale({ value: 5 }) !== 16 || jit.exitCount(scale) !== 0) throw new Error("wrong product");

// CHECK-FUNCTION: scale
// CHECK-PASS: graph building
// CHECK: [[OUTER:v[0-9]+]]:pointer = LoadOuterEnvironment
// CHECK: [[TABLE:v[0-9]+]] = Load{{(Immutable)?}}EnvironmentBinding 0 ([[OUTER]])
// CHECK: CheckValue 0x{{[0-9a-f]+}} ([[TABLE]])
