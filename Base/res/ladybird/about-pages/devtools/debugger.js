/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The debugger of the tab, which runs for as long as the session does. A script can pause while any panel shows, so
// nothing here waits for the panel with the sources.

import { element, icon, setPressed, toolButton } from "./dom.js";
import { isGone } from "./protocol.js";

const BREAKPOINTS_SETTING = "breakpoints";
const EXCEPTIONS_SETTING = "sources.exceptions";
const MAXIMUM_SAVED_BREAKPOINTS = 200;
// A step ends in the next pause soon, and what shows stays until then.
const RESUME_DELAY = 150;

const PAUSE_REASONS = {
    breakpoint: "Paused on breakpoint",
    breakpointConditionThrown: "The condition failed",
    debuggerStatement: "Paused on debugger statement",
    exception: "Paused on exception",
};

const RESUME_LIMITS = { "step-over": "next", "step-into": "step", "step-out": "finish" };

const COMMAND_OF_KEY = { F8: "resume", F10: "step-over", F11: "step-into" };

const EXCEPTION_CHOICES = ["none", "uncaught", "all"];

const isSamePlace = (a, b) => a.url === b.url && a.line === b.line && a.column === b.column;

/**
 * The breakpoints that the user set. Each has its place in the source, `{ url, line, column }`, without a column for
 * the first place in the line. The server sets them again in each page that the tab goes to, and the browser keeps them
 * for the next session with the site.
 */
class Breakpoints {
    #session;
    #onChange;
    #onError;
    all = [];

    constructor(session, { onChange, onError }) {
        this.#session = session;
        this.#onChange = onChange;
        this.#onError = onError;
        session.siteSettings.onSite(values => this.#restore(values[BREAKPOINTS_SETTING]));
    }

    #restore(saved) {
        const restored = [];
        const changed = [];
        for (const breakpoint of Array.isArray(saved) ? saved : []) {
            const { url, line, column = null, condition = "", logValue = "", text = "", isEnabled } = breakpoint ?? {};
            if (![url, condition, logValue, text].every(member => typeof member === "string")) continue;
            if (!Number.isSafeInteger(line) || (column !== null && !Number.isSafeInteger(column))) continue;
            const existing = this.all.find(other => isSamePlace(other, { url, line, column }));
            if (existing) {
                // Another site with the same script may have left it here, with options of its own.
                const options = { condition, logValue, text, isEnabled: isEnabled !== false };
                if (Object.keys(options).every(name => existing[name] === options[name])) continue;
                changed.push(Object.assign(existing, options));
                continue;
            }
            restored.push({
                kind: "breakpoint",
                url,
                line,
                column,
                sourceId: null,
                condition,
                logValue,
                text,
                isEnabled: isEnabled !== false,
                // It may be one of another page.
                isRestored: true,
            });
        }
        if (!restored.length && !changed.length) return;
        this.all.push(...restored);
        this.#sort();
        this.#onChange();
        for (const breakpoint of restored) if (breakpoint.isEnabled) this.#send("setBreakpoint", breakpoint, true);
        for (const breakpoint of changed)
            this.#send(breakpoint.isEnabled ? "setBreakpoint" : "removeBreakpoint", breakpoint, true);
    }

    of(file) {
        return file ? this.all.filter(({ url }) => url === file.url) : [];
    }

    find(file, { line, column }) {
        return this.of(file).find(breakpoint => breakpoint.line === line && breakpoint.column === column) ?? null;
    }

    async add(file, { line, column, script }, members = {}) {
        const breakpoint = {
            kind: "breakpoint",
            url: file.url,
            line,
            column,
            // The server tells the scripts of a document apart by their names only.
            sourceId: script.isInlineSource || !file.url ? script.actor : null,
            condition: "",
            logValue: "",
            isEnabled: true,
            text: "",
            ...members,
        };
        this.all.push(breakpoint);
        this.#sort();
        this.#onChange();
        if (await this.#send("setBreakpoint", breakpoint)) this.#save(breakpoint);
        else this.#drop(breakpoint);
        return breakpoint;
    }

    remove(breakpoint) {
        this.#drop(breakpoint);
        if (breakpoint.isEnabled) this.#send("removeBreakpoint", breakpoint);
    }

    setEnabled(breakpoint, isEnabled) {
        if (breakpoint.isEnabled === isEnabled) return;
        breakpoint.isEnabled = isEnabled;
        this.#save(breakpoint);
        this.#onChange();
        this.#send(isEnabled ? "setBreakpoint" : "removeBreakpoint", breakpoint);
    }

    /** Sets when the breakpoint stops, or what it logs instead. */
    setOptions(breakpoint, { condition = "", logValue = "" }) {
        Object.assign(breakpoint, { condition, logValue, isEnabled: true });
        this.#save(breakpoint);
        this.#onChange();
        this.#send("setBreakpoint", breakpoint);
    }

    #sort() {
        this.all.sort((a, b) => (a.url < b.url ? -1 : a.url > b.url ? 1 : a.line - b.line || a.column - b.column));
    }

    #drop(breakpoint) {
        const index = this.all.indexOf(breakpoint);
        if (index >= 0) this.all.splice(index, 1);
        this.#updateSaved(saved => saved.filter(other => !isSamePlace(other, breakpoint)));
        this.#onChange();
    }

    #save(breakpoint) {
        // Code without an address is not there in another session.
        if (!breakpoint.url || !this.all.includes(breakpoint)) return;
        const { url, line, column, condition, logValue, isEnabled, text } = breakpoint;
        this.#updateSaved(saved => [
            ...saved.filter(other => !isSamePlace(other, breakpoint)),
            { url, line, column, condition, logValue, isEnabled, text },
        ]);
    }

    #updateSaved(change) {
        this.#session.siteSettings.update(BREAKPOINTS_SETTING, saved =>
            change(Array.isArray(saved) ? saved : []).slice(-MAXIMUM_SAVED_BREAKPOINTS)
        );
    }

    async #send(type, { url, line, column, sourceId, condition, logValue }, isSilent = false) {
        const location = { sourceUrl: url, line, ...(column === null ? {} : { column }) };
        // The name of a script is only good for the page that it is in.
        const isHere = this.#session.resources("source").some(({ actor }) => actor === sourceId);
        if (sourceId !== null && isHere) location.sourceId = sourceId;
        const options = { condition: condition || null, logValue: logValue || null };
        try {
            await this.#session.request(
                "breakpoints",
                type,
                type === "setBreakpoint" ? { location, options } : { location }
            );
            return true;
        } catch (error) {
            if (isGone(error)) return true;
            if (type === "setBreakpoint" && !isSilent) this.#onError("The breakpoint could not be set");
            return false;
        }
    }
}

/** The debugger of a session. What it does goes to the listeners, as `listen` describes them. */
export class Debugger {
    #session;
    #settings;
    #notify;
    #listeners = new Set();
    // The state of each target that is paused, in the order that they paused in. The page and the frames in other
    // processes pause by themselves.
    #pauses = [];
    #clearTimer = 0;
    #isInterrupting = false;
    #isSkipping = false;

    /** The first pause, which is the one to show, as the `{ why, frame }` of the server, or null. */
    pause = null;

    constructor(session, { settings, notify }) {
        this.#session = session;
        this.#settings = settings;
        this.#notify = notify;
        session.onResource("thread-state", { available: states => this.#onState(states.at(-1)) });
        session.onTarget(() => {
            this.#isInterrupting = false;
            this.#tell("changed");
        });
        session.signal.addEventListener("abort", () => clearTimeout(this.#clearTimer));
        if (this.exceptions !== "none") this.#applyExceptions();
        this.breakpoints = new Breakpoints(session, {
            onChange: () => this.#tell("breakpointsChanged"),
            onError: notify,
        });
    }

    /**
     * Listens with an object of functions, all of them optional:
     * - `paused(pause)`, for each pause as it comes to show, and at once if there is one
     * - `resuming()` when the script goes on. It may pause again right away, as after a step.
     * - `resumed()` when it did not
     * - `changed()` when a button may have to look different
     * - `breakpointsChanged()`
     */
    listen(listener) {
        this.#listeners.add(listener);
        if (this.pause) listener.paused?.(this.pause);
        return () => this.#listeners.delete(listener);
    }

    get isInterrupting() {
        return this.#isInterrupting;
    }

    /** What the script paused on, in words. */
    get reason() {
        return PAUSE_REASONS[this.pause?.why?.type] ?? "Paused";
    }

    /** "resume", which also pauses, "step-over", "step-into" or "step-out". */
    async command(name) {
        const { target } = this.#session;
        try {
            if (this.pause) {
                const type = RESUME_LIMITS[name];
                await this.#session
                    .targetOf(this.pause)
                    .request("thread", "resume", type ? { resumeLimit: { type } } : {});
            } else if (target && name === "resume" && !this.#isInterrupting) {
                // FIXME: Pause the frames that run in another process as well.
                this.#isInterrupting = true;
                this.#tell("changed");
                await target.request("thread", "interrupt", { when: "onNext" });
            }
        } catch (error) {
            // The script went on, or stopped, before the request got there.
            if (isGone(error) || error.code === "wrongState") return;
            this.#isInterrupting = false;
            this.#tell("changed");
            this.#notify("The script could not be paused");
        }
    }

    /** Takes a key that stands for a command, and returns whether it did. */
    takeKey(event) {
        if (event.altKey || event.ctrlKey || event.metaKey) return false;
        let command = COMMAND_OF_KEY[event.key];
        if (event.shiftKey) command = event.key === "F11" ? "step-out" : undefined;
        if (!command || (command !== "resume" && !this.pause)) return false;
        this.command(command);
        return true;
    }

    /** "none", "uncaught" or "all" */
    get exceptions() {
        const saved = this.#settings.get(EXCEPTIONS_SETTING);
        return EXCEPTION_CHOICES.includes(saved) ? saved : "none";
    }

    set exceptions(value) {
        this.#settings.set(EXCEPTIONS_SETTING, value);
        this.#applyExceptions();
    }

    get isSkipping() {
        return this.#isSkipping;
    }

    /** Whether to run past breakpoints and debugger statements. */
    set isSkipping(isSkipping) {
        this.#isSkipping = isSkipping;
        this.#configure({ skipBreakpoints: isSkipping, shouldPauseOnDebuggerStatement: !isSkipping });
        this.#tell("changed");
    }

    #applyExceptions() {
        const { exceptions } = this;
        this.#configure({
            pauseOnExceptions: exceptions !== "none",
            ignoreCaughtExceptions: exceptions === "uncaught",
        });
        this.#tell("changed");
    }

    #configure(configuration) {
        this.#session
            .request("threadConfiguration", "updateConfiguration", { configuration })
            .catch(error => isGone(error) || this.#notify("The debugger could not be changed"));
    }

    #onState(state) {
        if (!state) return;
        const target = this.#session.targetOf(state);
        if (target === this.#session.target) this.#isInterrupting = false;
        const index = this.#pauses.findIndex(pause => this.#session.targetOf(pause) === target);
        const isShown = index >= 0 && this.#pauses[index] === this.pause;
        if (state.state === "paused" && state.frame) {
            // After a step the pause keeps its place.
            if (index >= 0) this.#pauses[index] = state;
            else {
                this.#pauses.push(state);
                // The page can go away while it is paused.
                target.signal.addEventListener("abort", () => this.#dropPauseOf(target), { once: true });
            }
            if (isShown || !this.pause) this.#show(state);
        } else if (isShown) {
            this.#tell("resuming");
            clearTimeout(this.#clearTimer);
            this.#clearTimer = setTimeout(() => this.#dropPauseOf(target), RESUME_DELAY);
        } else if (index >= 0) this.#pauses.splice(index, 1);
        this.#tell("changed");
    }

    #show(pause) {
        clearTimeout(this.#clearTimer);
        this.pause = pause;
        // What the user runs sees the variables of the place where the script is.
        this.#session.pausedFrame = { target: this.#session.targetOf(pause), actor: pause.frame.actor };
        this.#tell("paused", pause);
    }

    #dropPauseOf(target) {
        const index = this.#pauses.findIndex(pause => this.#session.targetOf(pause) === target);
        if (index < 0) return;
        const [dropped] = this.#pauses.splice(index, 1);
        if (dropped !== this.pause) return;
        clearTimeout(this.#clearTimer);
        this.pause = null;
        if (this.#pauses.length) this.#show(this.#pauses[0]);
        else this.#tell("resumed");
        this.#tell("changed");
    }

    #tell(name, ...details) {
        for (const listener of [...this.#listeners]) listener[name]?.(...details);
    }
}

/** The buttons to pause, to go on and to step. */
export class DebuggerButtons {
    #debugger;
    #resume;
    #steps;

    constructor(debuggerOfTab) {
        this.#debugger = debuggerOfTab;
        const button = (label, iconName, command) =>
            toolButton({ label, icon: iconName, onClick: () => debuggerOfTab.command(command) });
        this.#resume = button("Pause (F8)", "pause", "resume");
        this.#steps = [
            button("Step over (F10)", "step-over", "step-over"),
            button("Step into (F11)", "step-into", "step-into"),
            button("Step out (⇧F11)", "step-out", "step-out"),
        ];
        this.elements = [this.#resume, ...this.#steps];
        this.update();
    }

    update() {
        const { pause, isInterrupting } = this.#debugger;
        const label = `${pause ? "Resume" : isInterrupting ? "Waiting for the script" : "Pause"} (F8)`;
        if (this.#resume.dataset.tooltip !== label) {
            this.#resume.replaceChildren(icon(pause ? "resume" : "pause"));
            this.#resume.setAttribute("aria-label", label);
            this.#resume.dataset.tooltip = label;
        }
        setPressed(this.#resume, !pause && isInterrupting);
        for (const button of this.#steps) button.disabled = !pause;
    }
}

/** What the bar shows while the script is paused: why, and the buttons to go on. */
export class PausedBar {
    #debugger;
    #buttons;
    #label;
    #isRedundant = false;

    /** `onShow()` shows where the script is. */
    constructor(debuggerOfTab, { onShow }) {
        this.#debugger = debuggerOfTab;
        this.#buttons = new DebuggerButtons(debuggerOfTab);
        this.#label = element("button", { type: "button", class: "tool paused-reason", onclick: onShow });
        this.element = element(
            "div",
            { class: "paused-bar", role: "group", "aria-label": "Debugger", hidden: true },
            this.#label,
            this.#buttons.elements
        );
        debuggerOfTab.listen({
            paused: () => {
                this.#label.textContent = debuggerOfTab.reason;
                this.#label.dataset.tooltip = "Show in Sources";
                this.#updateVisibility();
            },
            resumed: () => this.#updateVisibility(),
            changed: () => this.#buttons.update(),
        });
    }

    /** Whether the panel on screen has the same buttons. */
    set isRedundant(isRedundant) {
        this.#isRedundant = isRedundant;
        this.#updateVisibility();
    }

    #updateVisibility() {
        this.element.hidden = this.#isRedundant || !this.#debugger.pause;
    }
}
