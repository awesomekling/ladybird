// OPTIONS: warmup=0,threshold=64
// A single invocation of a loop can cross the interpreter-to-JIT boundary often enough to
// compile its caller, even before the loop back edges alone would exhaust its budget.

function increment(value) {
    return value + 1;
}
jit.prepare(increment);
increment(0);
jit.compile(increment);

function sum(count) {
    let result = 0;
    for (let i = 0; i < count; ++i) result += increment(i);
    return result;
}
if (sum(128) !== 8256) throw new Error("Wrong sum across OSR");

// CHECK-FUNCTION: sum
// CHECK-PASS: graph building
// CHECK: osr entry at pc
