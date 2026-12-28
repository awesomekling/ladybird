// The call feedback of an inlined function mixes the callees of all its callers. Where it calls a function that an
// argument holds, and the code knows the argument, the callee is the function the argument held at compile time.

function wrap(func) {
    const wrapper = a => b => func(a, b);
    wrapper.arity = 2;
    wrapper.func = func;
    return wrapper;
}
function call(wrapper, a, b) {
    return wrapper.arity === 2 ? wrapper.func(a, b) : wrapper(a)(b);
}
jit.prepare(call);
for (let i = 0; i < 24; ++i) call(wrap(new Function("a", "b", `return a * ${i} + b`)), i, 1);

const add = wrap((a, b) => a + b);
jit.prepare(add.func);
for (let i = 0; i < 10; ++i) add.func(i, 1);
function increment(x) {
    return call(add, x, 1);
}
jit.prepare(increment);
for (let i = 0; i < 10; ++i) increment(i);
jit.compile(increment);
if (increment(4) !== 5 || jit.exitCount(increment) !== 0) throw new Error("wrong sum");

// CHECK-FUNCTION: increment
// CHECK-PASS: frame initialization
// CHECK: [[HELD:v[0-9]+]] = LoadNamed +1
// CHECK: CheckValue 0x{{[0-9a-f]+}} ([[HELD]])
// CHECK: Int32Add
// CHECK-COUNT-0: CallSlowPath Call

// Code that finds another function there exits once, and does not rely on it again.
add.func = (a, b) => a - b;
if (increment(4) !== 3 || jit.exitCount(increment) !== 1) throw new Error("the replaced function did not exit");
