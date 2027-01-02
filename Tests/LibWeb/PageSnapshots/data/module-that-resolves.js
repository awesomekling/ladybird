export const { resolve } = import.meta;
export const load = specifier => import(specifier);
export const loadByTimer = specifier =>
    setTimeout(`import("${specifier}").then(({ address }) => (window.addressByTimer = address))`, 100);
