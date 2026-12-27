//! Authentication helpers: Argon2 password hashing/verification, CSPRNG passwords,
//! and HS256 JWT signing/verification.

use std::time::Duration;

use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use argon2::Argon2;
use chrono::Utc;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use rand::Rng;
use serde::{Deserialize, Serialize};
use velvet_common::{AppError, AppResult, User, UserRole};
use uuid::Uuid;

const RANDOM_PASSWORD_ALPHABET: &[u8] =
    b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnpqrstuvwxyz23456789";

/// Hashes a plaintext password using Argon2id with a random salt (PHC string format).
pub fn hash_password(password: &str) -> AppResult<String> {
    if password.is_empty() {
        return Err(AppError::Validation("password must not be empty".to_string()));
    }
    let argon2 = Argon2::default();
    argon2
        .hash_password(password.as_bytes())
        .map(|h| h.to_string())
        .map_err(|e| AppError::Internal(format!("failed to hash password: {e}")))
}

/// Verifies a plaintext password against a stored Argon2 PHC hash string.
pub fn verify_password(password: &str, hash: &str) -> AppResult<bool> {
    let parsed = PasswordHash::new(hash)
        .map_err(|e| AppError::Internal(format!("invalid stored password hash: {e}")))?;
    match Argon2::default().verify_password(password.as_bytes(), &parsed) {
        Ok(()) => Ok(true),
        Err(argon2::password_hash::Error::PasswordInvalid) => Ok(false),
        Err(e) => Err(AppError::Internal(format!("password verification failed: {e}"))),
    }
}

/// Generates a cryptographically random alphanumeric password of the requested length.
pub fn generate_random_password(len: usize) -> String {
    let mut rng = rand::rng();
    let target_len = len.max(12);
    (0..target_len)
        .map(|_| {
            let idx = rng.random_range(0..RANDOM_PASSWORD_ALPHABET.len());
            RANDOM_PASSWORD_ALPHABET[idx] as char
        })
        .collect()
}

/// Generates a cryptographically random 256-bit secret encoded as lowercase hex.
pub fn generate_random_secret() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill(&mut bytes);
    hex::encode(bytes)
}

/// JWT claims payload signed with HS256.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct JwtClaims {
    pub sub: Uuid,
    pub username: String,
    pub role: UserRole,
    pub iat: i64,
    pub exp: i64,
}

/// HS256 JWT signing and verification helper.
#[derive(Clone)]
pub struct JwtService {
    encoding_key: EncodingKey,
    decoding_key: DecodingKey,
    default_ttl: Duration,
}

impl JwtService {
    /// Creates a new [`JwtService`] using the given shared secret and default token TTL.
    pub fn new(secret: &str, default_ttl: Duration) -> AppResult<Self> {
        if secret.trim().is_empty() {
            return Err(AppError::Validation("JWT secret must not be empty".to_string()));
        }
        Ok(Self {
            encoding_key: EncodingKey::from_secret(secret.as_bytes())
                .map_err(|e| AppError::Internal(format!("invalid JWT encoding key: {e}")))?,
            decoding_key: DecodingKey::from_secret(secret.as_bytes())
                .map_err(|e| AppError::Internal(format!("invalid JWT decoding key: {e}")))?,
            default_ttl,
        })
    }

    /// Signs a JWT for `user` using the configured default TTL.
    ///
    /// Returns `(token, expires_at_unix_secs)`.
    pub fn sign(&self, user: &User) -> AppResult<(String, i64)> {
        self.sign_with_ttl(user, self.default_ttl)
    }

    /// Signs a JWT for `user` with an explicit TTL.
    ///
    /// Returns `(token, expires_at_unix_secs)`.
    pub fn sign_with_ttl(&self, user: &User, ttl: Duration) -> AppResult<(String, i64)> {
        let now = Utc::now().timestamp();
        let exp = now.saturating_add(i64::try_from(ttl.as_secs()).unwrap_or(i64::MAX));
        let claims = JwtClaims {
            sub: user.id,
            username: user.username.clone(),
            role: user.role,
            iat: now,
            exp,
        };
        let token = encode(&Header::new(Algorithm::HS256), &claims, &self.encoding_key)
            .map_err(|e| AppError::Internal(format!("failed to sign JWT: {e}")))?;
        Ok((token, exp))
    }

    /// Verifies and decodes an HS256 JWT, enforcing signature and expiration checks.
    pub fn verify(&self, token: &str) -> AppResult<JwtClaims> {
        let mut validation = Validation::new(Algorithm::HS256);
        validation.validate_exp = true;
        decode::<JwtClaims>(token, &self.decoding_key, &validation)
            .map(|data| data.claims)
            .map_err(|e| AppError::Unauthorized(format!("invalid or expired token: {e}")))
    }
}
