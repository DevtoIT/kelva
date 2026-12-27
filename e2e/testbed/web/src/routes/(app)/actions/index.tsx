import type { Component, i32, ServerHandle } from '@kelva/core';

import { Form, f64, lazy$, signal } from '@kelva/core';

import { incrementVault, readEncryptedCookie, readVault, recordPing, resetServerNote, setEncryptedCookie, submitNote, updateServerNote, verifySession } from '~/rpc.gen';

export interface ActionsProps {
	session: ServerHandle<'SessionToken'>;
	vaultToken: ServerHandle<'VaultSecret'>;
	ttlSeconds: number;
	initialCookieState: string;
	serverNote: string;
	serverCount: i32;
}

export const head = { title: 'Actions - Kelva Testbed', description: 'Form KVRQ RPC actions, single-round-trip revalidation, ServerHandle tokens, and encrypted cookies.' };

export const ActionsPage: Component<ActionsProps> = (props) => {
	const session = signal<ServerHandle<'SessionToken'>>(props.session);
	const vaultToken = signal<ServerHandle<'VaultSecret'>>(props.vaultToken);
	const formResult = signal<string>('idle');
	const revalidateRpcResult = signal<string>('idle');
	const unitActionStatus = signal<string>('idle');
	const modifierLog = signal<string>('idle');
	const outerClicks = signal<number>(0);
	const innerClicks = signal<number>(0);
	const handleResult = signal<string>('unverified');
	const handleError = signal<string>('');
	const vaultResult = signal<string>('unread');
	const vaultError = signal<string>('');
	const cookieResult = signal<string>(props.initialCookieState);
	const cookieError = signal<string>('');

	return (
		<div id="actions-page">
			<section class="tb-card">
				<h1>KVRQ Actions, ServerHandle, and Vault</h1>
				<p>
					Configured TTL: <strong id="actions-ttl">{props.ttlSeconds}</strong>s
				</p>
			</section>

			<section class="tb-card">
				<h2>Form Action (KVRQ RPC)</h2>
				<form id="action-form">
					<div class="tb-row" style={{ marginBottom: '0.75rem' }}>
						<input id="action-name" name="name" type="text" class="tb-input" placeholder="Your name" value="Ada" />
						<input id="action-message" name="message" type="text" class="tb-input" placeholder="Message" value="Hello KVRQ" />
						<button
							id="action-submit"
							type="button"
							class="tb-btn"
							onClick$={lazy$(async () => {
								const nameInput = document.getElementById('action-name') as HTMLInputElement | null;
								const msgInput = document.getElementById('action-message') as HTMLInputElement | null;
								const name = nameInput?.value ?? '';
								const message = msgInput?.value ?? '';
								try {
									formResult.value = await submitNote(name, message);
								} catch (err) {
									formResult.value = `error:${err instanceof Error ? err.message : String(err)}`;
								}
							})}>
							Submit Action
						</button>
					</div>
				</form>
				<p>
					Result: <strong id="action-result">{formResult}</strong>
				</p>
			</section>

			<section class="tb-card">
				<h2>Progressive &lt;Form&gt; &amp; Single-Round-Trip Revalidation</h2>
				<p>
					Server Note: <strong id="server-rendered-note">{props.serverNote}</strong> | Server Count: <strong id="server-rendered-count">{props.serverCount}</strong>
				</p>
				<Form
					id="revalidate-form"
					action={updateServerNote}
					onSuccess$={(res) => {
						revalidateRpcResult.value = res;
					}}>
					<div class="tb-row" style={{ marginBottom: '0.75rem' }}>
						<input id="revalidate-note" name="note" type="text" class="tb-input" value="revalidated-note" />
						<input id="revalidate-step" name="step" type="number" class="tb-input" value="3" />
						<button id="revalidate-submit" type="submit" class="tb-btn">
							Mutate &amp; Revalidate
						</button>
					</div>
				</Form>
				<p>
					RPC Return: <strong id="revalidate-rpc-result">{revalidateRpcResult}</strong>
				</p>
				<div class="tb-row">
					<button
						id="unit-ping-btn"
						type="button"
						class="tb-btn tb-btn-secondary"
						onClick$={lazy$(async () => {
							await recordPing(f64(2));
							unitActionStatus.value = 'pinged:2';
						})}>
						Record Unit Ping
					</button>
					<button
						id="reset-revalidate-btn"
						type="button"
						class="tb-btn tb-btn-secondary"
						onClick$={lazy$(async () => {
							await resetServerNote();
							unitActionStatus.value = 'reset:ok';
						})}>
						Reset Server Note
					</button>
					<strong id="unit-action-status">{unitActionStatus}</strong>
				</div>
			</section>

			<section class="tb-card">
				<h2>Synchronous Event Modifiers</h2>
				<form
					id="prevent-form"
					action="/should-not-navigate"
					method="get"
					onSubmit$prevent={lazy$(() => {
						modifierLog.value = 'submit-prevented';
					})}>
					<div class="tb-row" style={{ marginBottom: '0.75rem' }}>
						<button id="prevent-submit-btn" type="submit" class="tb-btn">
							Test onSubmit$prevent
						</button>
					</div>
				</form>
				<div
					id="stop-outer"
					class="tb-row"
					onClick$={lazy$(() => {
						outerClicks.value += 1;
					})}>
					<button
						id="stop-inner-btn"
						type="button"
						class="tb-btn tb-btn-secondary"
						onClick$stop={lazy$(() => {
							innerClicks.value += 1;
						})}>
						Test onClick$stop
					</button>
				</div>
				<p>
					Modifier: <strong id="modifier-log">{modifierLog}</strong> | Outer: <strong id="stop-outer-count">{outerClicks}</strong> | Inner:{' '}
					<strong id="stop-inner-count">{innerClicks}</strong>
				</p>
			</section>

			<section class="tb-card">
				<h2>Stateless ServerHandle (XChaCha20-Poly1305)</h2>
				<div class="tb-row">
					<button
						id="handle-verify"
						type="button"
						class="tb-btn"
						onClick$={lazy$(async () => {
							handleError.value = '';
							try {
								handleResult.value = await verifySession(session.value);
							} catch (err) {
								handleResult.value = 'failed';
								handleError.value = err instanceof Error ? err.message : String(err);
							}
						})}>
						Verify Session Handle
					</button>
				</div>
				<p>
					Session: <strong id="handle-result">{handleResult}</strong>
				</p>
				<p id="handle-error">{handleError}</p>
			</section>

			<section class="tb-card">
				<h2>Stateful Vault Handle (BLAKE3 MAC)</h2>
				<div class="tb-row">
					<button
						id="vault-read"
						type="button"
						class="tb-btn"
						onClick$={lazy$(async () => {
							vaultError.value = '';
							try {
								vaultResult.value = await readVault(vaultToken.value);
							} catch (err) {
								vaultResult.value = 'failed';
								vaultError.value = err instanceof Error ? err.message : String(err);
							}
						})}>
						Read Vault
					</button>
					<button
						id="vault-inc"
						type="button"
						class="tb-btn tb-btn-secondary"
						onClick$={lazy$(async () => {
							vaultError.value = '';
							try {
								const next = await incrementVault(vaultToken.value);
								vaultResult.value = `count:${next}`;
							} catch (err) {
								vaultResult.value = 'failed';
								vaultError.value = err instanceof Error ? err.message : String(err);
							}
						})}>
						Increment Vault
					</button>
				</div>
				<p>
					Vault: <strong id="vault-result">{vaultResult}</strong>
				</p>
				<p id="vault-error">{vaultError}</p>
			</section>

			<section class="tb-card">
				<h2>Encrypted Cookie State</h2>
				<div class="tb-row" style={{ marginBottom: '0.75rem' }}>
					<input id="cookie-input" type="text" class="tb-input" placeholder="Cookie payload" value="secret-cookie-value" />
					<button
						id="cookie-set"
						type="button"
						class="tb-btn"
						onClick$={lazy$(async () => {
							cookieError.value = '';
							const input = document.getElementById('cookie-input') as HTMLInputElement | null;
							try {
								cookieResult.value = await setEncryptedCookie(input?.value ?? '');
							} catch (err) {
								cookieResult.value = 'failed';
								cookieError.value = err instanceof Error ? err.message : String(err);
							}
						})}>
						Set Encrypted Cookie
					</button>
					<button
						id="cookie-read"
						type="button"
						class="tb-btn tb-btn-secondary"
						onClick$={lazy$(async () => {
							cookieError.value = '';
							try {
								cookieResult.value = await readEncryptedCookie();
							} catch (err) {
								cookieResult.value = 'failed';
								cookieError.value = err instanceof Error ? err.message : String(err);
							}
						})}>
						Read Encrypted Cookie
					</button>
				</div>
				<p>
					Cookie state: <strong id="cookie-result">{cookieResult}</strong>
				</p>
				<p id="cookie-error">{cookieError}</p>
			</section>
		</div>
	);
};

export default ActionsPage;
