// Exiting the packed element checks must resume at 'in', before the branch.
function readIfPresent(object, index) {
    if (index in object) return object[index];
    return "absent";
}

const values = [1, 2, 3];
let total = 0;
for (let i = 0; i < 1000; ++i) total += readIfPresent(values, i % 3);
print(total);
delete values[1];
print(readIfPresent(values, 1));
Object.setPrototypeOf(values, { 1: "inherited" });
print(readIfPresent(values, 1));
print(readIfPresent(values, 3));

const proxy = new Proxy(values, {
    has(target, key) {
        print("has", key);
        return key === "2";
    },
    get(target, key) {
        print("get", key);
        return target[key];
    },
});
print(readIfPresent(proxy, 0), readIfPresent(proxy, 2));
