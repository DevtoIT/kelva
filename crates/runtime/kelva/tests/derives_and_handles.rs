use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::{Duration, UNIX_EPOCH};

use kelva::prelude::*;

#[derive(Debug, Clone, PartialEq, Eq, HandlePayload, VaultPayload)]
struct UnitMarker;

#[derive(Debug, Clone, PartialEq, Eq, HandlePayload, VaultPayload)]
struct TupleToken(pub u64, String, Option<i32>);

#[derive(Debug, Clone, PartialEq, Eq, HandlePayload, VaultPayload)]
#[kelva(schema = "CustomSessionSchemaV2")]
struct CustomSession {
    pub user_id: u64,
    role: String,
    flags: [bool; 3],
}

#[derive(Debug, Clone, PartialEq, Eq, HandlePayload)]
struct InnerItem {
    code: i16,
    label: String,
}

#[derive(Debug, Clone, PartialEq, HandlePayload)]
struct ComplexRecord {
    flag: bool,
    bytes_u8: u8,
    port: u16,
    count_u32: u32,
    id_u64: u64,
    wide_u128: u128,
    len_usize: usize,
    tiny_i8: i8,
    delta_i16: i16,
    offset_i32: i32,
    ts_i64: i64,
    wide_i128: i128,
    diff_isize: isize,
    ratio_f32: f32,
    score_f64: f64,
    initial: char,
    unit_val: (),
    created_at: std::time::SystemTime,
    nested: Box<InnerItem>,
    items: Vec<InnerItem>,
    bmap: BTreeMap<String, Vec<i32>>,
    bset: BTreeSet<String>,
    hmap: HashMap<String, u32>,
    hset: HashSet<i32>,
    pair: (String, i64, bool),
}

#[derive(Debug, Clone, PartialEq, Eq, HandlePayload, VaultPayload)]
#[repr(u8)]
enum AuthFlow {
    LoggedOut,
    Pending = 7,
    ApiKey(u64, Vec<String>),
    OAuth {
        provider: String,
        refresh_able: bool,
        org_id: Option<u32>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, HandlePayload, VaultPayload)]
struct GenericEnvelope<T> {
    seq: u32,
    payload: T,
}

#[derive(Debug, Clone, PartialEq, Eq, HandlePayload)]
struct ConstTag<const N: usize, const FLAG: bool> {
    id: u64,
}

#[test]
fn derive_schema_ids_and_unit_tuple_named_roundtrip() {
    assert_eq!(
        <UnitMarker as HandlePayload>::SCHEMA_ID,
        schema_id("UnitMarker")
    );
    assert_eq!(
        <UnitMarker as VaultPayload>::SCHEMA_ID,
        schema_id("UnitMarker")
    );
    assert_eq!(
        <CustomSession as HandlePayload>::SCHEMA_ID,
        schema_id("CustomSessionSchemaV2")
    );
    assert_eq!(
        <CustomSession as VaultPayload>::SCHEMA_ID,
        schema_id("CustomSessionSchemaV2")
    );

    let u_bytes = UnitMarker.encode_handle();
    assert_eq!(u_bytes, [] as [u8; 0]);
    assert_eq!(UnitMarker::decode_handle(&u_bytes), Some(UnitMarker));
    assert_eq!(UnitMarker::decode_handle(&[1]), None);

    let tup = TupleToken(99, "editor".to_owned(), Some(-42));
    let tup_bytes = tup.encode_handle();
    assert_eq!(TupleToken::decode_handle(&tup_bytes), Some(tup));

    let sess = CustomSession {
        user_id: 42,
        role: "admin".to_owned(),
        flags: [true, false, true],
    };
    let mut sess_bytes = sess.encode_handle();
    assert_eq!(
        CustomSession::decode_handle(&sess_bytes),
        Some(sess.clone())
    );
    sess_bytes.push(0);
    assert_eq!(CustomSession::decode_handle(&sess_bytes), None);
    assert_eq!(CustomSession::decode_handle(&sess_bytes[..3]), None);
}

#[test]
fn derive_complex_collections_enums_and_generics_roundtrip() {
    let mut bmap = BTreeMap::new();
    bmap.insert("scores".to_owned(), vec![10, 20, -5]);
    let mut bset = BTreeSet::new();
    bset.insert("read".to_owned());
    bset.insert("write".to_owned());
    let mut hmap = HashMap::new();
    hmap.insert("retries".to_owned(), 3);
    let mut hset = HashSet::new();
    hset.insert(7);
    hset.insert(-9);

    let rec = ComplexRecord {
        flag: true,
        bytes_u8: 250,
        port: 8080,
        count_u32: 123_456,
        id_u64: 9_876_543_210,
        wide_u128: u128::MAX - 5,
        len_usize: 4096,
        tiny_i8: -120,
        delta_i16: -3200,
        offset_i32: -100_000,
        ts_i64: -9_000_000_000,
        wide_i128: i128::MIN + 7,
        diff_isize: -512,
        ratio_f32: 1.5,
        score_f64: -42.125,
        initial: 'K',
        unit_val: (),
        created_at: UNIX_EPOCH + Duration::new(1_700_000_000, 123_456_789),
        nested: Box::new(InnerItem {
            code: 7,
            label: "boxed".to_owned(),
        }),
        items: vec![
            InnerItem {
                code: 1,
                label: "one".to_owned(),
            },
            InnerItem {
                code: -2,
                label: "two".to_owned(),
            },
        ],
        bmap,
        bset,
        hmap,
        hset,
        pair: ("tuple".to_owned(), 77, false),
    };

    let encoded = rec.encode_handle();
    assert_eq!(ComplexRecord::decode_handle(&encoded), Some(rec));

    for variant in [
        AuthFlow::LoggedOut,
        AuthFlow::Pending,
        AuthFlow::ApiKey(77, vec!["repo:read".to_owned(), "org:admin".to_owned()]),
        AuthFlow::OAuth {
            provider: "github".to_owned(),
            refresh_able: true,
            org_id: Some(501),
        },
    ] {
        let bytes = variant.encode_handle();
        assert_eq!(AuthFlow::decode_handle(&bytes), Some(variant));
    }

    // Out-of-range enum variant discriminant fails closed.
    assert_eq!(AuthFlow::decode_handle(&99u16.to_le_bytes()), None);

    // Oversized Vec length prefix fails closed without OOM allocation.
    let bogus_vec = u32::MAX.to_le_bytes();
    assert_eq!(
        Vec::<String>::decode_handle_field(&mut kelva::HandleReader::new(&bogus_vec)),
        None
    );

    let env = GenericEnvelope {
        seq: 11,
        payload: InnerItem {
            code: 42,
            label: "generic".to_owned(),
        },
    };
    let env_bytes = env.encode_handle();
    assert_eq!(GenericEnvelope::decode_handle(&env_bytes), Some(env));
}

#[allow(unreachable_pub)]
mod aliased_kelva {
    pub use ::kelva::*;
}

#[derive(Debug, Clone, PartialEq, Eq, HandlePayload, VaultPayload)]
#[kelva(crate = "aliased_kelva", schema = "AliasedPayloadV1")]
struct AliasedPayload {
    id: u64,
}

#[test]
fn generic_schema_ids_custom_crate_pre_epoch_system_time_and_zero_byte_dos() {
    // Distinct generic instantiations must not collide on HandlePayload::SCHEMA_ID.
    assert_ne!(
        <GenericEnvelope<u32> as HandlePayload>::SCHEMA_ID,
        <GenericEnvelope<String> as HandlePayload>::SCHEMA_ID
    );

    // Tuple HandleFieldCodec computes a non-zero, order-sensitive FIELD_SCHEMA_TAG.
    assert_ne!(<(u32,) as HandleFieldCodec>::FIELD_SCHEMA_TAG, 0);
    assert_ne!(
        <(u32, String) as HandleFieldCodec>::FIELD_SCHEMA_TAG,
        <(String, u32) as HandleFieldCodec>::FIELD_SCHEMA_TAG
    );
    assert_ne!(
        <GenericEnvelope<(u32, String)> as HandlePayload>::SCHEMA_ID,
        <GenericEnvelope<(String, u32)> as HandlePayload>::SCHEMA_ID
    );

    // Const generics participate in HandlePayload::SCHEMA_ID.
    assert_ne!(
        <ConstTag<4, false> as HandlePayload>::SCHEMA_ID,
        <ConstTag<8, false> as HandlePayload>::SCHEMA_ID
    );
    assert_ne!(
        <ConstTag<4, false> as HandlePayload>::SCHEMA_ID,
        <ConstTag<4, true> as HandlePayload>::SCHEMA_ID
    );

    // Custom #[kelva(crate = "...")] attribute works.
    let aliased = AliasedPayload { id: 123 };
    assert_eq!(
        <AliasedPayload as HandlePayload>::SCHEMA_ID,
        schema_id("AliasedPayloadV1")
    );
    assert_eq!(
        AliasedPayload::decode_handle(&aliased.encode_handle()),
        Some(aliased)
    );

    // Pre-epoch sub-second SystemTime roundtrip.
    for ts in [
        UNIX_EPOCH,
        UNIX_EPOCH - Duration::from_millis(500),
        UNIX_EPOCH - Duration::from_millis(1500),
        UNIX_EPOCH - Duration::from_secs(2),
    ] {
        let encoded = ts.encode_handle();
        assert_eq!(std::time::SystemTime::decode_handle(&encoded), Some(ts));
    }

    // Zero-byte element DoS fails closed without spinning.
    let bogus = u32::MAX.to_le_bytes();
    assert_eq!(
        Vec::<()>::decode_handle_field(&mut kelva::HandleReader::new(&bogus)),
        None
    );
    assert_eq!(
        BTreeSet::<()>::decode_handle_field(&mut kelva::HandleReader::new(&bogus)),
        None
    );
    #[allow(clippy::zero_sized_map_values)]
    {
        assert_eq!(
            HashMap::<(), ()>::decode_handle_field(&mut kelva::HandleReader::new(&bogus)),
            None
        );
    }

    // Small legitimate zero-byte Vec still roundtrips.
    let small_units = vec![(), (), ()];
    let mut encoded_units = Vec::new();
    small_units.encode_handle_field(&mut encoded_units);
    assert_eq!(
        Vec::<()>::decode_handle_field(&mut kelva::HandleReader::new(&encoded_units)),
        Some(small_units)
    );
}

#[cfg(feature = "http")]
#[test]
fn sealed_handle_assigns_without_cast_and_preserves_cast_compat() {
    use std::sync::Arc;

    use kelva::http::{HeaderMap, Uri};
    use kelva::{HandleCodec, SsrContext};

    struct GeneratedPropsLike {
        session: SealedHandle,
        vault_token: SealedHandle,
        legacy_cast: SealedHandle,
    }

    let codec = Arc::new(HandleCodec::new(Keyring::new(1, [7u8; 32])));
    let actor = [9u8; 32];
    let mut ssr = SsrContext::with_handles(0, 0x1234, Arc::clone(&codec), actor);
    let mut page_ctx = PageContext::new(&mut ssr, HeaderMap::new(), Uri::from_static("/"), actor);
    let vault = Vault::<CustomSession>::new(1);

    let sess_payload = CustomSession {
        user_id: 7,
        role: "member".to_owned(),
        flags: [false, true, false],
    };
    let session = page_ctx.seal(&sess_payload).expect("seal stateless");
    let legacy_cast = page_ctx
        .seal_with_ttl(&sess_payload, 120)
        .expect("seal with ttl")
        .cast();
    let vault_token = page_ctx
        .mint_vault(&vault, sess_payload.clone())
        .expect("mint vault");

    let props = GeneratedPropsLike {
        session,
        vault_token,
        legacy_cast,
    };
    assert_ne!(props.session, props.vault_token);
    assert_ne!(props.session, props.legacy_cast);

    let frame = ssr.kbp.into_bytes();
    let handles = kelva::kbp::extract_kbp_handles(&frame);
    assert_eq!(handles.len(), 3);

    let req_ctx = RequestContext::new(HeaderMap::new(), Uri::from_static("/_kv/rpc"), actor, codec);
    let sh0 = ServerHandle::<CustomSession>::stateless(handles[0].to_vec());
    assert_eq!(req_ctx.open(&sh0).expect("open stateless"), sess_payload);

    let sh2 = ServerHandle::<CustomSession>::vault(handles[2].to_vec());
    let role = req_ctx
        .with_vault(&vault, &sh2, |entry| entry.role.clone())
        .expect("read vault");
    assert_eq!(role, "member");
}
