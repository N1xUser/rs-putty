//! Kerberos login through the Windows security support provider.
use crate::{Profile, ssh::Client, transport::Front, wide};
use anyhow::{Context, Result, bail, ensure};
use russh::{
    GssapiAuthenticator, GssapiStep,
    client::{AuthResult, Handle},
};
use std::{ffi::c_void, ptr::null, sync::Arc};
use windows_sys::Win32::Security::{Authentication::Identity::*, Credentials::SecHandle};

/// Object identifier of Kerberos 5, in DER.
const KERBEROS: &[u8] = b"\x06\x09\x2a\x86\x48\x86\xf7\x12\x01\x02\x02";
const CONTINUE: i32 = 0x90312;
const COMPLETE: i32 = 0x90313;
const COMPLETE_AND_CONTINUE: i32 = 0x90314;

struct Context5 {
    credentials: SecHandle,
    context: Option<SecHandle>,
    target: Vec<u16>,
    flags: u32,
}
// SAFETY: the handles are plain identifiers and this value has a single owner.
unsafe impl Send for Context5 {}
impl Context5 {
    fn new(host: &str, delegate: bool) -> Result<Self> {
        let mut credentials = SecHandle::default();
        let (package, mut expiry) = (wide("Kerberos"), 0i64);
        // SAFETY: every pointer is valid during the call.
        let code = unsafe {
            AcquireCredentialsHandleW(
                null(),
                package.as_ptr(),
                SECPKG_CRED_OUTBOUND,
                null(),
                null(),
                None,
                null(),
                &mut credentials,
                &mut expiry,
            )
        };
        ensure!(code >= 0, "no Kerberos credentials ({code:#x})");
        let delegate = if delegate { ISC_REQ_DELEGATE } else { 0 };
        Ok(Self {
            credentials,
            context: None,
            target: wide(&format!("host/{host}")),
            flags: ISC_REQ_MUTUAL_AUTH
                | ISC_REQ_REPLAY_DETECT
                | ISC_REQ_CONFIDENTIALITY
                | ISC_REQ_INTEGRITY
                | ISC_REQ_ALLOCATE_MEMORY
                | delegate,
        })
    }
    /// Produces the next token. The flag tells whether the context is ready.
    fn step(&mut self, token: &[u8]) -> Result<(Vec<u8>, bool)> {
        let mut given = SecBuffer {
            cbBuffer: token.len() as u32,
            BufferType: SECBUFFER_TOKEN,
            pvBuffer: token.as_ptr() as *mut c_void,
        };
        let input = SecBufferDesc {
            ulVersion: 0,
            cBuffers: 1,
            pBuffers: &mut given,
        };
        let mut made = SecBuffer {
            BufferType: SECBUFFER_TOKEN,
            ..Default::default()
        };
        let mut output = SecBufferDesc {
            ulVersion: 0,
            cBuffers: 1,
            pBuffers: &mut made,
        };
        let mut next = self.context.unwrap_or_default();
        let (mut attributes, mut expiry) = (0, 0i64);
        // SAFETY: the buffers and handles stay alive during the call, and the output
        // token belongs to the system until FreeContextBuffer.
        unsafe {
            let code = InitializeSecurityContextW(
                &self.credentials,
                self.context.as_ref().map_or(null(), |c| c as *const _),
                self.target.as_ptr(),
                self.flags,
                0,
                SECURITY_NATIVE_DREP,
                if self.context.is_some() {
                    &input
                } else {
                    null()
                },
                0,
                &mut next,
                &mut output,
                &mut attributes,
                &mut expiry,
            );
            let out = if made.pvBuffer.is_null() {
                vec![]
            } else {
                let data =
                    std::slice::from_raw_parts(made.pvBuffer as *const u8, made.cbBuffer as usize)
                        .to_vec();
                FreeContextBuffer(made.pvBuffer);
                data
            };
            ensure!(code >= 0, "Kerberos error {code:#x}");
            self.context = Some(next);
            Ok((
                out,
                ![CONTINUE, COMPLETE, COMPLETE_AND_CONTINUE].contains(&code),
            ))
        }
    }
    fn sign(&self, data: &[u8]) -> Result<Vec<u8>> {
        let context = self.context.as_ref().context("No security context")?;
        let mut sizes = SecPkgContext_Sizes::default();
        // SAFETY: the context is valid and the buffers outlive the calls.
        unsafe {
            let code = QueryContextAttributesW(
                context,
                SECPKG_ATTR_SIZES,
                &mut sizes as *mut _ as *mut c_void,
            );
            ensure!(code == 0, "Kerberos error {code:#x}");
            let mut mic = vec![0u8; sizes.cbMaxSignature as usize];
            let mut buffers = [
                SecBuffer {
                    cbBuffer: data.len() as u32,
                    BufferType: SECBUFFER_DATA,
                    pvBuffer: data.as_ptr() as *mut c_void,
                },
                SecBuffer {
                    cbBuffer: mic.len() as u32,
                    BufferType: SECBUFFER_TOKEN,
                    pvBuffer: mic.as_mut_ptr() as *mut c_void,
                },
            ];
            let message = SecBufferDesc {
                ulVersion: 0,
                cBuffers: 2,
                pBuffers: buffers.as_mut_ptr(),
            };
            let code = MakeSignature(context, 0, &message, 0);
            ensure!(code == 0, "Kerberos error {code:#x}");
            mic.truncate(buffers[1].cbBuffer as usize);
            Ok(mic)
        }
    }
}
impl Drop for Context5 {
    fn drop(&mut self) {
        // SAFETY: both handles belong to this value.
        unsafe {
            if let Some(context) = &self.context {
                DeleteSecurityContext(context);
            }
            FreeCredentialsHandle(&self.credentials);
        }
    }
}
impl GssapiAuthenticator for Context5 {
    type Error = anyhow::Error;
    async fn gssapi_step(
        &mut self,
        mechanism: Option<Vec<u8>>,
        token: Option<Vec<u8>>,
        mic_data: Vec<u8>,
    ) -> Result<GssapiStep> {
        if mechanism.is_some_and(|m| m != KERBEROS) {
            bail!("The server chose an unknown GSSAPI mechanism");
        }
        let (out, ready) = self.step(&token.unwrap_or_default())?;
        if ready {
            Ok(GssapiStep::Complete {
                token: (!out.is_empty()).then_some(out),
                mic: Some(self.sign(&mic_data)?),
            })
        } else {
            Ok(GssapiStep::Continue { token: out })
        }
    }
}
pub(crate) async fn login(
    s: &mut Handle<Client>,
    user: &str,
    p: &Profile,
    front: &Arc<dyn Front>,
) -> Result<AuthResult> {
    let (host, _) = p.logical();
    front.event(&format!("Attempting GSSAPI authentication as host/{host}"));
    let mut context = Context5::new(&host, p.options.gssapi_delegate)?;
    // Without a ticket there is nothing to offer, so check it before asking the server
    Context5::new(&host, p.options.gssapi_delegate)?.step(&[])?;
    s.authenticate_gssapi_with_mic(user, vec![KERBEROS.to_vec()], &mut context)
        .await
}
