// Keep the caller in the interpreter so map runs in its own frame even after its loop gets hot.
function apply(values, callback, receiver) {
    return values.map(callback, receiver);
}
jit.neverCompile(apply);

const input = Array.from({ length: 256 }, (_, i) => i);
function add(value, index) {
    return this.offset + value + index;
}
const receiver = { offset: 7 };
let sum = 0;
for (let i = 0; i < 128; ++i) sum += apply(input, add, receiver)[i];
print(sum);

// A different callback reenters the builtin, deletes a future element and then throws.
let calls = 0;
try {
    apply(input, (value, index, array) => {
        ++calls;
        if (index === 0) delete array[1];
        if (index === 4) throw apply([value], add, receiver)[0];
        return value;
    });
} catch (error) {
    print(error, calls);
}

const result = apply(input, add, receiver);
print(result.length, 1 in result, result[2]);
