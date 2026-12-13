// Both branches of the first test can reach the same closure. Only the
// paths that get past the second test need to allocate its environment.
function lookup(flag, value) {
    if (flag) value = value + 1;
    if (value < 0) return value * 2;
    var cached = value;
    return () => cached;
}

lookup(true, 1)();
