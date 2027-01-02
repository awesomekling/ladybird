import { ofSecond } from "./second-of-a-cycle.js";
export * as second from "./second-of-a-cycle.js";
export let ofFirst = "first";
export const changeFirst = () => (ofFirst += "!");
export const readSecond = () => ofSecond;
