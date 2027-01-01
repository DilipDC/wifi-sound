use rcgen::{
    BasicConstraints, CertificateParams, DnType, DistinguishedName,
    ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose,
};
use std::{fs, net::IpAddr, path::PathBuf};

pub struct TlsMaterial {
    pub ca_pem: String,
    pub server_cert_pem: String,
    pub server_key_pem: String,
}

fn certificate_directory() -> Result<PathBuf, String> {
    let base = std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("LOCALAPPDATA"))
        .map(PathBuf::from)
        .ok_or_else(|| "Windows application-data folder is unavailable".to_string())?;
    Ok(base.join("WiFiSound").join("certificates"))
}

fn ca_params() -> Result<CertificateParams, String> {
    let mut params = CertificateParams::new(Vec::<String>::new())
        .map_err(|error| format!("Could not create local CA parameters: {error}"))?;
    let mut name = DistinguishedName::new();
    name.push(DnType::CommonName, "WiFi Sound Local CA");
    params.distinguished_name = name;
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    Ok(params)
}

/// Create a persistent local certificate authority and a fresh server certificate
/// for the current LAN IP. The CA certificate stays stable between app launches.
pub fn create_server_certificate(ip: IpAddr) -> Result<TlsMaterial, String> {
    let directory = certificate_directory()?;
    fs::create_dir_all(&directory)
        .map_err(|error| format!("Could not create certificate folder: {error}"))?;

    let ca_cert_path = directory.join("wifi-sound-ca.crt");
    let ca_key_path = directory.join("wifi-sound-ca-key.pem");

    let (ca_pem, ca_key, ca_signer) = if ca_cert_path.exists() && ca_key_path.exists() {
        let cert_pem = fs::read_to_string(&ca_cert_path)
            .map_err(|error| format!("Could not read local CA certificate: {error}"))?;
        let key_pem = fs::read_to_string(&ca_key_path)
            .map_err(|error| format!("Could not read local CA private key: {error}"))?;
        let key = KeyPair::from_pem(&key_pem)
            .map_err(|error| format!("Local CA private key is invalid: {error}"))?;
        // rcgen 0.13 reconstructs the issuer object from the same persistent key
        // and deterministic CA subject/usage parameters. The installed CA PEM is
        // retained byte-for-byte; only the temporary signer object is recreated.
        let signer = ca_params()?
            .self_signed(&key)
            .map_err(|error| format!("Could not restore local CA signer: {error}"))?;
        (cert_pem, key, signer)
    } else {
        let key = KeyPair::generate()
            .map_err(|error| format!("Could not generate local CA key: {error}"))?;
        let signer = ca_params()?
            .self_signed(&key)
            .map_err(|error| format!("Could not create local CA certificate: {error}"))?;
        let cert_pem = signer.pem();
        fs::write(&ca_cert_path, &cert_pem)
            .map_err(|error| format!("Could not save local CA certificate: {error}"))?;
        fs::write(&ca_key_path, key.serialize_pem())
            .map_err(|error| format!("Could not save local CA private key: {error}"))?;
        (cert_pem, key, signer)
    };

    let mut server_params = CertificateParams::new(vec![ip.to_string()])
        .map_err(|error| format!("Could not create HTTPS certificate parameters: {error}"))?;
    let mut server_name = DistinguishedName::new();
    server_name.push(DnType::CommonName, format!("WiFi Sound {ip}"));
    server_params.distinguished_name = server_name;
    server_params.is_ca = IsCa::NoCa;
    server_params.use_authority_key_identifier_extension = true;
    server_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    server_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];

    let server_key = KeyPair::generate()
        .map_err(|error| format!("Could not generate HTTPS server key: {error}"))?;
    let server_cert = server_params
        .signed_by(&server_key, &ca_signer, &ca_key)
        .map_err(|error| format!("Could not sign HTTPS server certificate: {error}"))?;

    Ok(TlsMaterial {
        ca_pem,
        server_cert_pem: server_cert.pem(),
        server_key_pem: server_key.serialize_pem(),
    })
}
