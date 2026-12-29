// Constants and computed elements must end up in the same slots when an
// allocation goes through the runtime, including across a collection.
function make(value) {
    return [1, value, "three", -0, null, value.x, 6.5, undefined, true, value, "last"];
}

jit.prepare(make);
for (let i = 0; i < 10; ++i) make({ x: i });
jit.compile(make);

const arrays = [];
for (let i = 0; i < 3000; ++i) {
    const array = make({ x: i });
    if (i % 500 === 0) gc();
    if (i % 499 === 0) arrays.push(array);
}
gc();
for (const array of arrays) {
    console.log(array.length, array.join(), array[1] === array[9], array[1].x, Object.is(array[3], -0));
}
