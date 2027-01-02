test("replacing an entry does not grow the table", () => {
    const map = new WeakMap();
    const set = new WeakSet();
    const keys = Array.from({ length: 64 }, () => ({}));

    for (const key of keys) {
        map.set(key, 1);
        set.add(key);
        const mapSize = getExternalMemorySize(map);
        const setSize = getExternalMemorySize(set);

        map.set(key, 2);
        set.add(key);
        expect(map.get(key)).toBe(2);
        expect(getExternalMemorySize(map)).toBe(mapSize);
        expect(getExternalMemorySize(set)).toBe(setSize);
    }
});
