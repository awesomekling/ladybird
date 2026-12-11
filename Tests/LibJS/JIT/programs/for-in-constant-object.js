// Named properties are guarded by the shape, but elements can change
// without a shape change. A key may also come from the prototype.
const names = { a: 1, longerThanInlineStorage: 2, "λ": 3, "": 4 };

function matches(source) {
    let count = 0;
    for (const key in source) {
        if (names.hasOwnProperty(key)) count++;
    }
    return count;
}

const source = Object.create({ longerThanInlineStorage: true });
source.a = source.b = source["λ"] = source[""] = true;
let total = 0;
for (let i = 0; i < 1000; ++i) total += matches(source);
print(total);
names[0] = 5;
print(matches([1, 2]));
delete names[0];
print(matches([1, 2]));
names.b = 6;
print(matches(source));
delete names.a;
print(matches(source));
