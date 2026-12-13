// Keep the call opaque so the compiler must account for possible shape changes.
function opaque() {
    eval("");
}

function readAcrossCall(first, second) {
    const before = first.a + second.b;
    opaque();
    return before + second.b;
}

function makeFirst() {
    return { a: 10 };
}
const first = makeFirst();
const second = { b: 4 };
jit.prepare(readAcrossCall);
for (let i = 0; i < 10; ++i) readAcrossCall(first, second);
jit.compile(readAcrossCall);
if (readAcrossCall(first, second) !== 18) throw new Error("bad result");

makeFirst().extra = 1;
if (readAcrossCall(first, second) !== 18) throw new Error("bad result after unrelated transition");
if (jit.discardCount(readAcrossCall) !== 0) throw new Error("unnecessary dependency");

second.extra = 2;
if (readAcrossCall(first, second) !== 18) throw new Error("bad result after transition");
if (jit.discardCount(readAcrossCall) !== 1) throw new Error("missing dependency");

// CHECK-FUNCTION: readAcrossCall
// CHECK-PASS: check elimination
// CHECK: AssumeValid
