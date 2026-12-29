// Numbers of every kind, and values that are none, reach arithmetic that saw int32 and double operands.

const add = (x, y) => x + y;
const scale = x => x * 1.5;
const scaleField = object => object.x * 1.5;
const scaleElement = array => array[0] * 1.5;
function scaleAndKeep(array) {
    const x = array[0];
    return [x * 1.5, x];
}
const describe = value => (Object.is(value, -0) ? "-0" : String(value));

// When two number checks share an ordered comparison, either or both
// operands can still need conversion. A NaN itself is already a number.
const product = (x, y) => x * y;
for (let i = 0; i < 2_000; ++i) product(i + 0.25, i - 0.5);
const factors = [0.25, -5, -0, NaN, Infinity, 4];
for (const x of factors) {
    for (const y of factors) console.log(describe(product(x, y)));
}
console.log(describe(product(1.5, "2")), describe(product(true, 2.5)));

const values = [
    0,
    -0,
    1,
    -1,
    0.5,
    -0.5,
    2 ** 31 - 1,
    -(2 ** 31),
    2 ** 31,
    5e-324,
    1.7976931348623157e308,
    NaN,
    -NaN,
    Infinity,
    -Infinity,
    true,
    false,
    null,
    undefined,
    "7",
    "x",
    [],
    {},
    { valueOf: () => 4.5 },
];

const object = { x: 0.5 };
const array = [0.5];
for (const value of values) {
    for (let i = 0; i < 2_000; ++i) {
        add(i, i + 0.5);
        add(i + 0.5, i);
        object.x = array[0] = i % 2 ? i : i + 0.25;
        scale(object.x);
        scaleField(object);
        scaleElement(array);
        scaleAndKeep(array);
    }
    console.log(describe(value), describe(add(value, 1.5)), describe(add(1.5, value)), describe(scale(value)));
    // Exiting the number check must recover the tagged value. The last
    // load also needs it on the hot path, after a successful check.
    object.x = array[0] = value;
    console.log(describe(scaleField(object)), describe(scaleElement(array)), ...scaleAndKeep(array).map(describe));
}
for (const value of [Symbol("s"), 1n]) {
    for (const operation of [() => add(value, 1.5), () => scale(value)]) {
        try {
            console.log(describe(operation()));
        } catch (error) {
            console.log(error.name);
        }
    }
}

// An int32 check of a property or element must recover the full value
// for the interpreter if the tag changes after warmup.
const maskField = object => object.x & 255;
const maskElement = (array, i) => array[i] & 255;
function maskAndKeep(object) {
    const x = object.x;
    return [x & 255, x];
}
for (const value of values) {
    for (let i = 0; i < 2_000; ++i) {
        object.x = array[0] = i;
        maskField(object);
        maskElement(array, 0);
        maskAndKeep(object);
    }
    object.x = array[0] = value;
    console.log(describe(maskField(object)), describe(maskElement(array, 0)), ...maskAndKeep(object).map(describe));
}
