describe("errors", () => {
    test("called on non-Map object", () => {
        expect(() => {
            Map.prototype.getOrInsert(1, 2);
        }).toThrowWithMessage(TypeError, "Not an object of type Map");
    });
});

describe("correct behavior", () => {
    test("length is 2", () => {
        expect(Map.prototype.getOrInsert).toHaveLength(2);
    });

    test("inserts new value", () => {
        const map = new Map();

        let result = map.getOrInsert(1, 2);
        expect(result).toBe(2);

        result = map.getOrInsert(3, 4);
        expect(result).toBe(4);
    });

    test("does not overwrite existing value", () => {
        const map = new Map([[1, 2]]);

        let result = map.getOrInsert(1, 3);
        expect(result).toBe(2);
    });

    test("preserves undefined values and key order as the map grows", () => {
        const map = new Map();
        const keys = [-0, NaN, ...Array.from({ length: 64 }, (_, i) => "key number " + i)];
        for (const key of keys) {
            expect(map.getOrInsert(key, undefined)).toBeUndefined();
        }
        gc();
        for (let i = 63; i >= 0; --i) {
            const key = ("-" + keys[i + 2]).slice(1);
            expect(map.getOrInsert(key, i)).toBeUndefined();
        }
        expect(map.getOrInsert(0, 1)).toBeUndefined();
        expect(map.getOrInsert(NaN, 2)).toBeUndefined();
        expect([...map.keys()]).toEqual([0, NaN, ...keys.slice(2)]);
    });
});
