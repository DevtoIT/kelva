import type { FormHTMLAttributes } from './jsx-types';
import type { ReadonlySignal } from './signal';
import type { RpcAction } from './ssr/rpc';
import type { KelvaNode } from './types';

import { LAZY_EVENT_FLAGS } from './render';
import { createContext, useContext } from './scope';
import { computed, signal } from './signal';

export interface FormStatus {
	readonly pending: ReadonlySignal<boolean>;
	readonly error: ReadonlySignal<Error | null>;
}

export interface FormProps<Args extends unknown[] = unknown[], Ret = unknown> extends Omit<FormHTMLAttributes<HTMLFormElement>, 'action' | 'onError$'> {
	readonly action: RpcAction<Args, Ret>;
	readonly resetOnSuccess?: boolean;
	readonly onSuccess$?: (result: Ret) => void | Promise<void>;
	readonly onError$?: (error: Error) => void | Promise<void>;
}

const IDLE_FORM_STATUS: FormStatus = { pending: computed(() => false), error: computed<Error | null>(() => null) };

const FormStatusContext = createContext<FormStatus>(IDLE_FORM_STATUS);

export function useFormStatus(): FormStatus {
	return useContext(FormStatusContext);
}

export function Form<Args extends unknown[] = unknown[], Ret = unknown>(props: FormProps<Args, Ret>): KelvaNode {
	const { action, resetOnSuccess, onSuccess$, onError$, method, children, ...restProps } = props;
	const submitHandlers: Array<{ readonly fn: (ev: SubmitEvent) => void; readonly stop: boolean; readonly self: boolean }> = [];
	const formAttrs: Record<string, unknown> = {};
	for (const [key, value] of Object.entries(restProps)) {
		if (key.startsWith('onSubmit$')) {
			if (typeof value === 'function') {
				const mods = key.slice('onSubmit$'.length).split('$');
				const fnFlags = ((value as unknown as Record<symbol, unknown>)[LAZY_EVENT_FLAGS] as number | undefined) ?? 0;
				submitHandlers.push({ fn: value as (ev: SubmitEvent) => void, stop: mods.includes('stop') || (fnFlags & 2) !== 0, self: mods.includes('self') || (fnFlags & 4) !== 0 });
			}
			continue;
		}
		formAttrs[key] = value;
	}

	const pending = signal(false);
	const error = signal<Error | null>(null);
	const status: FormStatus = { pending, error };
	let inflight = 0;
	let submitSeq = 0;

	const handleSubmit = async (ev: SubmitEvent): Promise<void> => {
		for (const handler of submitHandlers) {
			if (handler.self && ev.target !== ev.currentTarget) {
				continue;
			}
			if (handler.stop) {
				ev.stopPropagation();
			}
			handler.fn(ev);
		}
		const formEl = (ev.currentTarget ?? ev.target) as HTMLFormElement | null;
		if (formEl === null) {
			return;
		}
		const formData = new FormData(formEl, ev.submitter);
		submitSeq += 1;
		const seq = submitSeq;
		inflight += 1;
		pending.value = true;
		error.value = null;
		formEl.setAttribute('data-kv-pending', '');
		try {
			let outcome: { readonly ok: true; readonly value: Ret } | { readonly ok: false } = { ok: false };
			try {
				const args = typeof action.decodeFormData === 'function' ? action.decodeFormData(formData) : ([formData] as unknown as Args);
				const result = await action(...args);
				outcome = { ok: true, value: result };
				if (resetOnSuccess === true && seq === submitSeq) {
					formEl.reset();
				}
			} catch (err: unknown) {
				const normalized = err instanceof Error ? err : new Error(String(err));
				if (seq === submitSeq) {
					error.value = normalized;
					if (onError$ !== undefined) {
						await onError$(normalized);
					}
				}
			}
			if (outcome.ok && seq === submitSeq && onSuccess$ !== undefined) {
				await onSuccess$(outcome.value);
			}
		} finally {
			inflight -= 1;
			if (inflight === 0) {
				pending.value = false;
				formEl.removeAttribute('data-kv-pending');
			}
		}
	};

	return (
		<FormStatusContext.Provider value={status}>
			<form {...formAttrs} method={method ?? 'post'} action={action.formPath} onSubmit$prevent={handleSubmit}>
				{children}
			</form>
		</FormStatusContext.Provider>
	);
}
