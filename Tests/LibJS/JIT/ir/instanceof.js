// The prototype of a class is a data property that cannot change.

class Base {}
class Derived extends Base {}
function isDerived(value) {
    return value instanceof Derived;
}

function Mutable() {}
function isMutable(value) {
    return value instanceof Mutable;
}

const configurable = () => {};
Object.defineProperty(configurable, "prototype", { value: Derived.prototype, configurable: true });
function isConfigurable(value) {
    return value instanceof configurable;
}

const derived = new Derived();
const original = new Mutable();
jit.prepare(isDerived);
jit.prepare(isMutable);
jit.prepare(isConfigurable);
for (let i = 0; i < 10; ++i) {
    const value = i & 1 ? derived : original;
    isDerived(value);
    isMutable(value);
    isConfigurable(value);
}
jit.compile(isDerived);
jit.compile(isMutable);
jit.compile(isConfigurable);

// CHECK-FUNCTION: isDerived
// CHECK-PASS: frame initialization
// CHECK-NOT: LoadNamed
// CHECK: HasInPrototypeChain

// CHECK-FUNCTION: isMutable
// CHECK-PASS: frame initialization
// CHECK: LoadNamed
// CHECK: HasInPrototypeChain

// CHECK-FUNCTION: isConfigurable
// CHECK-PASS: frame initialization
// CHECK: LoadNamed
// CHECK: HasInPrototypeChain

gc();
if (!isDerived(derived) || isDerived(original)) throw new Error("wrong class prototype");
if (!isMutable(original)) throw new Error("wrong initial prototype");
Mutable.prototype = {};
if (isMutable(original) || !isMutable(new Mutable())) throw new Error("missed a change of prototype");

// A non-writable but configurable property can be redefined.
if (!isConfigurable(derived)) throw new Error("wrong initial configurable prototype");
Object.defineProperty(configurable, "prototype", { value: Base.prototype });
if (!isConfigurable(new Base())) throw new Error("missed a redefinition of prototype");

// A fixed prototype does not prevent an inherited @@hasInstance from changing.
Object.defineProperty(Base, Symbol.hasInstance, { value: () => false });
if (isDerived(derived)) throw new Error("missed a change of @@hasInstance");
