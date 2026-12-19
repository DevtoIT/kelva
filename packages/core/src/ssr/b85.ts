const ALPHABET = '!#$%()*+,.0123456789:;=?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[]^_abcdefghijklmnopqrstuvwxyz{|}~';
let lut: Int8Array | null = null;

function getLut(): Int8Array {
	if (lut === null) {
		lut = new Int8Array(128).fill(-1);
		for (let i = 0; i < ALPHABET.length; i += 1) {
			lut[ALPHABET.charCodeAt(i)] = i;
		}
	}
	return lut;
}

export function decodeB85(input: string): ArrayBuffer {
	const len = input.length;
	if (len % 5 === 1) {
		throw new Error('Invalid kelva-b85 length');
	}
	const table = getLut();
	const outLen = Math.floor((len * 4) / 5);
	const out = new Uint8Array(outLen);
	for (let i = 0, o = 0; i < len; i += 5) {
		let acc = 0;
		for (let j = 0; j < 5; j += 1) {
			let val = 84;
			if (i + j < len) {
				const c = input.charCodeAt(i + j);
				const mapped = c < 128 ? (table[c] ?? -1) : -1;
				if (mapped < 0) {
					throw new Error('Invalid kelva-b85 character');
				}
				val = mapped;
			}
			acc = acc * 85 + val;
		}
		if (acc > 0xffffffff) {
			throw new Error('Invalid kelva-b85 overflow');
		}
		for (let shift = 24; shift >= 0 && o < outLen; shift -= 8) {
			out[o] = (acc >>> shift) & 0xff;
			o += 1;
		}
	}
	return out.buffer;
}
