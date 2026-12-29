// Exponentiation of numbers uses the same double operation as Math.pow.
function power(x, y) {
    return x ** y;
}

function cube(x) {
    return x ** 3;
}

function big(x) {
    return x ** 2n;
}

jit.prepare(power);
jit.prepare(cube);
jit.prepare(big);
for (let i = 0; i < 10; ++i) {
    power(i + 0.5, i - 4);
    cube(i);
    big(BigInt(i));
}
jit.compile(power);
jit.compile(cube);
jit.compile(big);

// CHECK-FUNCTION: power
// CHECK-PASS: frame initialization
// CHECK: [[BASE:v[0-9]+]]:float64 = CheckNumber
// CHECK: [[EXPONENT:v[0-9]+]]:float64 = CheckNumber
// CHECK: [[RESULT:v[0-9]+]]:float64 = CallFloat64Pow ([[BASE]], [[EXPONENT]])
// CHECK-NEXT: BoxFloat64 ([[RESULT]])

// CHECK-FUNCTION: cube
// CHECK-PASS: frame initialization
// CHECK: [[BASE:v[0-9]+]]:float64 = CheckNumber
// CHECK: CallFloat64Pow ([[BASE]], #0x4008000000000000)

// CHECK-FUNCTION: big
// CHECK-PASS: frame initialization
// CHECK-NOT: CallFloat64Pow
// CHECK: CallSlowPath Exp

if (!Object.is(cube(-0), -0) || cube(-3) !== -27 || big(6n) !== 36n) throw new Error("Wrong power");
if (power(NaN, 0) !== 1 || !Number.isNaN(power(1, Infinity)) || power(-0, -3) !== -Infinity)
    throw new Error("Wrong special value");

// A failed number check leaves both conversions to the interpreter.
let order = "";
function operand(name, value) {
    return {
        valueOf() {
            order += name;
            return value;
        },
    };
}
if (power(operand("a", 3), operand("b", 2)) !== 9 || order !== "ab") throw new Error("Wrong coercion order");
