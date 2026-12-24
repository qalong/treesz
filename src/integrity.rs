use ring::signature::{ED25519, UnparsedPublicKey};
use sha2::{Digest, Sha256};
use std::{io::Read, path::Path};
pub const PUBLIC_KEY: Option<&str> = option_env!("TREESZ_UPDATE_PUBLIC_KEY");
pub fn verify(hash: Sha256, digest: &str, signature: Option<(&str, &[u8])>) -> Result<(), String> {
    let bytes = hash.finalize();
    if digest != format!("sha256:{bytes:x}") {
        return Err("更新包 SHA-256 校验失败，已停止安装".into());
    }
    if let Some((key, sig)) = signature {
        if key.len() != 64 || !key.is_ascii() {
            return Err("发布公钥配置错误".into());
        }
        let public = (0..64)
            .step_by(2)
            .map(|i| u8::from_str_radix(&key[i..i + 2], 16))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| "无效更新公钥")?;
        UnparsedPublicKey::new(&ED25519, public)
            .verify(&bytes, sig)
            .map_err(|_| "更新包签名验证失败")?;
    }
    Ok(())
}
pub fn check(
    hash: Sha256,
    digest: &str,
    url: &str,
    client: &reqwest::blocking::Client,
) -> Result<(), String> {
    if let Some(key) = PUBLIC_KEY {
        let mut sig = Vec::new();
        client
            .get(format!("{url}.sig"))
            .send()
            .and_then(|r| r.error_for_status())
            .map_err(|_| "无法下载签名")?
            .take(65)
            .read_to_end(&mut sig)
            .map_err(|_| "无法读取签名")?;
        verify(hash, digest, Some((key, &sig)))
    } else {
        verify(hash, digest, None)
    }
}
pub fn space(dir: &Path, needed: u64) -> Result<(), String> {
    let disks = crate::volumes::list()?;
    if let Some(disk) = disks
        .iter()
        .filter(|v| dir.starts_with(&v.path))
        .max_by_key(|v| v.path.as_os_str().len())
        && disk.available < needed
    {
        return Err(format!(
            "更新空间不足，至少需要 {}",
            crate::format::human_size(needed)
        ));
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    #[test]
    fn verifies_signed_digest_and_rejects_tampering() {
        let pair = Ed25519KeyPair::from_seed_unchecked(&[1; 32]).unwrap();
        let key = pair
            .public_key()
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let mut hash = Sha256::new();
        hash.update(b"test package");
        let bytes = hash.clone().finalize();
        let digest = format!("sha256:{bytes:x}");
        let sig = pair.sign(&bytes);
        verify(hash.clone(), &digest, Some((&key, sig.as_ref()))).unwrap();
        assert!(verify(hash.clone(), &digest, Some((&key, &[0; 64]))).is_err());
        hash.update(b"corrupt");
        assert!(verify(hash, &digest, None).is_err());
    }
}
