// The JIT can use named accesses for a known key and named loads for several
// keys on one shape. Repeat the calls to exercise compiled code at low thresholds.

const iterations = 100;

describe("keyed accesses by known keys in JIT code", () => {
    test("accessor-style keyed loads and stores", () => {
        class Store {
            constructor() {
                this.attributes = { a: 1, b: 2 };
            }
            get(key) {
                return this.attributes[key];
            }
            set(key, value) {
                this.attributes[key] = value;
            }
            sum() {
                return this.get("a") + this.get("b");
            }
        }
        const store = new Store();
        for (let i = 0; i < iterations; ++i) {
            store.set("a", i);
            expect(store.sum()).toBe(i + 2);
        }
        // Other keys, shapes and missing properties after compilation.
        store.attributes.c = 3;
        expect(store.sum()).toBe(iterations - 1 + 2);
        expect(store.get("c")).toBe(3);
        expect(store.get("missing")).toBeUndefined();
        const key = "b";
        expect(store.get(key)).toBe(2);
        expect(store.get("a".repeat(1))).toBe(iterations - 1);
        store.attributes = { b: 10, a: 20 };
        expect(store.sum()).toBe(30);
        Object.defineProperty(store.attributes, "a", { get: () => 40 });
        expect(store.sum()).toBe(50);
    });

    test("switching between fields of a record and encountering a new key", () => {
        function read(record, field) {
            return record[field];
        }
        const first = Symbol("id");
        const second = Symbol("id");
        const record = { [first]: 11, [second]: 22, name: "example" };
        for (let i = 0; i < iterations; ++i) {
            expect(read(record, first)).toBe(11);
            expect(read(record, second)).toBe(22);
            expect(read(record, "name")).toBe("example");
        }
        let conversions = 0;
        const field = {
            [Symbol.toPrimitive]() {
                ++conversions;
                record[first] = 33;
                return first;
            },
        };
        expect(read(record, field)).toBe(33);
        expect(conversions).toBe(1);
        expect(read(record, Symbol("id"))).toBeUndefined();
        expect(read(record, second)).toBe(22);
    });

    test("keyed accesses with symbol keys", () => {
        const key = Symbol("key");
        function read(object) {
            return object[key];
        }
        function write(object, value) {
            object[key] = value;
        }
        const object = { [key]: 0 };
        for (let i = 0; i < iterations; ++i) {
            write(object, i);
            expect(read(object)).toBe(i);
        }
        expect(read({ [key]: "other" })).toBe("other");
        expect(read({})).toBeUndefined();
    });
});
