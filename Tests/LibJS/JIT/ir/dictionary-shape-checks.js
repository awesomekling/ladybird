// A dictionary can change in place. Check its generation even when its shape is one of several that share a load.
function read(object) {
    return object.x;
}
function readEither(object) {
    return object.x;
}
function dictionary(x) {
    const object = { x };
    for (let i = 0; i < 160; ++i) object["p" + i] = i;
    return object;
}

const a = dictionary(42);
const b = dictionary(73);
const c = { x: 123 };
jit.prepare(read);
jit.prepare(readEither);
for (let i = 0; i < 10; ++i) {
    read(a);
    readEither(i & 1 ? b : c);
}
jit.compile(read);
jit.compile(readEither);
if (read(a) !== 42 || readEither(b) !== 73 || readEither(c) !== 123) throw new Error("wrong property");
if (jit.exitCount(read) !== 0 || jit.exitCount(readEither) !== 0) throw new Error("unexpected exit");

delete a.x;
Object.defineProperty(b, "x", { get: () => 11 });
if (read(a) !== undefined || readEither(b) !== 11) throw new Error("stale property");
if (jit.exitCount(read) !== 1 || jit.exitCount(readEither) !== 1) throw new Error("missed a generation change");

// CHECK-FUNCTION: read
// CHECK-PASS: graph building
// CHECK: CheckShape {{.*@}}
// CHECK: LoadNamed

// CHECK-FUNCTION: readEither
// CHECK-PASS: graph building
// CHECK: CheckShape {{.*@}}
// CHECK: LoadNamed
