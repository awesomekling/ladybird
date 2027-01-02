import { ofFirst } from "./first-of-a-cycle.js";
export let ofSecond = "second";
export const changeSecond = () => (ofSecond += "!");
export const readFirst = () => ofFirst;
