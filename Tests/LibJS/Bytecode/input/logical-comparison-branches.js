// Each comparison can branch directly when the whole chain is a test.
// The inner && in the final expression still has to produce a value.
function decide(x, y, z) {
    if (x === 0 || y === 1 || z === 2) return 1;
    return x > y && y > z ? 2 : (x < y && y) || z;
}

decide(3, 2, 1);
