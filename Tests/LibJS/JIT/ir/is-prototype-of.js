// Object.prototype.isPrototypeOf walks the prototype chain of its argument inline.

class A {}
class B extends A {}
const objects = [new A(), new B(), {}, []];
function count(n) {
    let total = 0;
    for (let i = 0; i < n; ++i) if (A.prototype.isPrototypeOf(objects[i & 3])) ++total;
    return total;
}
jit.prepare(count);
count(20);
jit.compile(count);
if (count(8) !== 4) throw new Error("wrong prototype chains");

// CHECK-FUNCTION: count
// CHECK-PASS: frame initialization
// CHECK: HasInPrototypeChain
// CHECK-NOT: CallNative

// A second walk with the same value and prototype can reuse the first result.
function twice(value) {
    const first = value instanceof A;
    const second = value instanceof A;
    return (first ? 1 : 0) + (second ? 2 : 0);
}

// A change anywhere along the chain can change the result.
function changePrototype(value, middle, prototype) {
    const first = value instanceof A;
    Object.setPrototypeOf(middle, prototype);
    const second = value instanceof A;
    return (first ? 1 : 0) + (second ? 2 : 0);
}

const middle = Object.create(null);
const child = Object.create(middle);
jit.prepare(twice);
jit.prepare(changePrototype);
for (let i = 0; i < 10; ++i) {
    twice(objects[i & 3]);
    changePrototype(child, middle, i & 1 ? null : A.prototype);
}
jit.compile(twice);
jit.compile(changePrototype);

// CHECK-FUNCTION: twice
// CHECK-PASS: check elimination
// CHECK: HasInPrototypeChain
// CHECK-NOT: HasInPrototypeChain

// CHECK-FUNCTION: changePrototype
// CHECK-PASS: check elimination
// CHECK: HasInPrototypeChain
// CHECK: HasInPrototypeChain

if (twice(child) !== 0 || twice(new B()) !== 3) throw new Error("Wrong result for repeated instanceof");
if (changePrototype(child, middle, A.prototype) !== 2 || changePrototype(child, middle, null) !== 1)
    throw new Error("Ignored a change to an intermediate prototype");

// A proxy further up the chain must get both calls to [[GetPrototypeOf]].
let calls = 0;
const dynamic = new Proxy(
    {},
    {
        getPrototypeOf() {
            return ++calls === 1 ? A.prototype : null;
        },
    }
);
if (twice(Object.create(dynamic)) !== 1 || calls !== 2) throw new Error("Missing getPrototypeOf trap");
