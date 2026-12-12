// REQUIRES: inline-allocation
// OPTIONS: inline-depth=2

// A closure that nothing but the frames of inlined calls of it refers to is never allocated.

function apply(f, x) {
    return f(x);
}

function doubled(n) {
    let sum = 0;
    for (let i = 0; i < n; i++) sum += apply(x => x * 2, i);
    return sum;
}
jit.prepare(doubled);
jit.prepare(apply);
for (let i = 0; i < 10; ++i) doubled(10);
jit.compile(doubled);

// CHECK-FUNCTION: doubled
// CHECK-PASS: graph building
// CHECK: AllocateFunction
// CHECK-PASS: escape analysis
// CHECK-NOT: AllocateFunction
// CHECK: Int32Mul

// A closure that code reads as a value is allocated.

function returned(n) {
    const f = x => x + n;
    apply(f, n);
    return f;
}
jit.prepare(returned);
for (let i = 0; i < 10; ++i) returned(i);
jit.compile(returned);

// CHECK-FUNCTION: returned
// CHECK-PASS: escape analysis
// CHECK: [[CLOSURE:v[0-9]+]] = AllocateFunction
// CHECK: Return ([[CLOSURE]])

// A closure of a sloppy function, arrow functions included, which shows its frames as the legacy caller of the
// functions they call, is allocated when an inlined call of it calls a function without the frames of inlined calls.

function callee() {
    return 1;
}
function sloppyCaller(n) {
    let sum = 0;
    for (let i = 0; i < n; i++)
        sum += apply(function (x) {
            return callee() + x;
        }, i);
    return sum;
}
function sloppyArrowCaller(n) {
    let sum = 0;
    for (let i = 0; i < n; i++) sum += apply(x => callee() + x, i);
    return sum;
}
function strictCaller(n) {
    "use strict";
    let sum = 0;
    for (let i = 0; i < n; i++) sum += apply(x => callee() + x, i);
    return sum;
}
jit.prepare(sloppyCaller);
jit.prepare(sloppyArrowCaller);
jit.prepare(strictCaller);
for (let i = 0; i < 10; ++i) {
    sloppyCaller(10);
    sloppyArrowCaller(10);
    strictCaller(10);
}
jit.compile(sloppyCaller);
jit.compile(sloppyArrowCaller);
jit.compile(strictCaller);

// CHECK-FUNCTION: sloppyCaller
// CHECK-PASS: escape analysis
// CHECK: AllocateFunction

// CHECK-FUNCTION: sloppyArrowCaller
// CHECK-PASS: escape analysis
// CHECK: AllocateFunction

// CHECK-FUNCTION: strictCaller
// CHECK-PASS: escape analysis
// CHECK-NOT: AllocateFunction

// A nested function on a path that never ran need not publish the inlined caller's frame.
// If that path is later taken, resume at the creation of the nested function.
function chooseClosure(enabled) {
    return (function (flag) {
        if (flag) return () => 42;
        return null;
    })(enabled);
}
jit.prepare(chooseClosure);
for (let i = 0; i < 20; ++i) chooseClosure(false);
jit.compile(chooseClosure);
if (chooseClosure(true)() !== 42) throw new Error("failed to resume at closure creation");

// CHECK-FUNCTION: chooseClosure
// CHECK-PASS: graph building
// CHECK: AllocateFunction
// CHECK: Exit NoFeedback
// CHECK-PASS: escape analysis
// CHECK-NOT: AllocateFunction
// CHECK: Exit NoFeedback

// A keyed cache miss can reconstruct the inlined closure on exit. Once a miss is recorded,
// recompilation should keep a slow path instead of repeatedly exiting.
function lookup(target, key) {
    "use strict";
    return (function read(table, name) {
        return table[name];
    })(target, key);
}
jit.prepare(lookup);
const table = { a: 12, b: 23 };
for (let i = 0; i < 20; ++i) lookup(table, i % 2 ? "a" : "b");
jit.compile(lookup);
if (lookup(table, "b") !== 23) throw new Error("wrong cached value");
const accessor = {
    get value() {
        return 42;
    },
    get throws() {
        throw table;
    },
};
if (lookup(accessor, "value") !== 42) throw new Error("wrong getter result");
try {
    lookup(accessor, "throws");
    throw new Error("getter did not throw");
} catch (error) {
    if (error !== table) throw error;
}

// CHECK-FUNCTION: lookup
// CHECK-PASS: graph building
// CHECK: AllocateFunction
// CHECK-PASS: escape analysis
// CHECK-NOT: AllocateFunction
// CHECK: ProbeKeyedCache
// CHECK: Exit SlowPath

// A callback passed to another function can run many times for one allocation.
function viaCallback(key) {
    "use strict";
    return apply(name => table[name], key);
}
jit.prepare(viaCallback);
for (let i = 0; i < 20; ++i) viaCallback(i % 2 ? "a" : "b");
jit.compile(viaCallback);
if (viaCallback("a") !== 12) throw new Error("wrong callback result");

// CHECK-FUNCTION: viaCallback
// CHECK-PASS: graph building
// CHECK: ProbeKeyedCache
// CHECK: CallSlowPath GetByValue
