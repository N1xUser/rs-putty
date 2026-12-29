//! Named pipes that only the current user can open.
use crate::wide;
use anyhow::{Result, ensure};
use sha2::Digest;
use std::{ffi::c_void, os::windows::io::AsRawHandle, ptr::null_mut};
use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authentication::Identity::*, Authorization::*, Cryptography::*, *},
    System::{Threading::*, WindowsProgramming::GetUserNameA},
};

/// A name that other users cannot derive, as PuTTY does.
fn obfuscate(text: &str) -> String {
    const BLOCK: usize = CRYPTPROTECTMEMORY_BLOCK_SIZE as usize;
    let mut data = text.as_bytes().to_vec();
    data.push(0);
    data.resize(data.len().next_multiple_of(BLOCK), 0);
    // SAFETY: the buffer is writable and its length is a multiple of the block size.
    unsafe {
        CryptProtectMemory(
            data.as_mut_ptr() as *mut c_void,
            data.len() as u32,
            CRYPTPROTECTMEMORY_CROSS_PROCESS,
        )
    };
    let mut hash = sha2::Sha256::new();
    hash.update((data.len() as u32).to_be_bytes());
    hash.update(&data);
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}
fn user_name() -> String {
    let mut buf = [0u8; 512];
    let mut n = buf.len() as u32;
    // SAFETY: the buffer is writable for `n` bytes.
    unsafe {
        if GetUserNameExA(NameUserPrincipal, buf.as_mut_ptr(), &mut n) {
            let name = String::from_utf8_lossy(&buf[..n as usize]).into_owned();
            return name.split('@').next().unwrap_or_default().into();
        }
        n = buf.len() as u32;
        if GetUserNameA(buf.as_mut_ptr(), &mut n) == 0 {
            return String::new();
        }
    }
    String::from_utf8_lossy(&buf[..n.saturating_sub(1) as usize]).into_owned()
}
pub fn name(service: &str, secret: &str) -> String {
    format!(r"\\.\pipe\{service}.{}.{}", user_name(), obfuscate(secret))
}
/// Security identifier of the current user, as binary data.
fn own_sid() -> Result<Vec<u8>> {
    let mut token = null_mut();
    // SAFETY: the token is closed below and the buffer has the size the system asked for.
    unsafe {
        ensure!(
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) != 0,
            std::io::Error::last_os_error()
        );
        let mut buf = vec![0u64; 64];
        let mut n = 0;
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr() as *mut c_void,
            (buf.len() * 8) as u32,
            &mut n,
        );
        CloseHandle(token);
        ensure!(ok != 0, std::io::Error::last_os_error());
        let sid = (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid;
        let len = GetLengthSid(sid) as usize;
        Ok(std::slice::from_raw_parts(sid as *const u8, len).to_vec())
    }
}
/// Creates one more server end. With `first` the name must not exist yet.
pub fn server(name: &str, first: bool) -> Result<NamedPipeServer> {
    let mut sid = own_sid()?;
    // SAFETY: every descriptor and pointer is valid until the pipe has been created.
    unsafe {
        let mut text = null_mut();
        ensure!(
            ConvertSidToStringSidW(sid.as_mut_ptr() as PSID, &mut text) != 0,
            std::io::Error::last_os_error()
        );
        let len = (0..).take_while(|i| *text.add(*i) != 0).count();
        let user = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text as *mut c_void);
        let rule = wide(&format!("O:{user}D:P(A;;GA;;;{user})"));
        let mut descriptor = null_mut();
        ensure!(
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                rule.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            ) != 0,
            std::io::Error::last_os_error()
        );
        let mut attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let made = ServerOptions::new()
            .first_pipe_instance(first)
            .create_with_security_attributes_raw(name, &mut attributes as *mut _ as *mut c_void);
        LocalFree(descriptor);
        Ok(made?)
    }
}
/// Keeps other programs of the same user from reading the memory of this one.
pub fn restrict_process() -> Result<()> {
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut sid = own_sid()?;
    // SAFETY: every descriptor and pointer is valid until the access list has been set.
    unsafe {
        let mut text = null_mut();
        ensure!(
            ConvertSidToStringSidW(sid.as_mut_ptr() as PSID, &mut text) != 0,
            std::io::Error::last_os_error()
        );
        let len = (0..).take_while(|i| *text.add(*i) != 0).count();
        let user = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text as *mut c_void);
        // The user may only wait for the process, ask about it and end it
        let rule = wide(&format!("D:P(A;;0x101401;;;{user})(A;;GA;;;SY)"));
        let mut descriptor = null_mut();
        ensure!(
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                rule.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            ) != 0,
            std::io::Error::last_os_error()
        );
        let set =
            SetKernelObjectSecurity(GetCurrentProcess(), DACL_SECURITY_INFORMATION, descriptor);
        let error = std::io::Error::last_os_error();
        LocalFree(descriptor);
        ensure!(set != 0, "Could not restrict the process: {error}");
        Ok(())
    }
}
/// Whether the current user owns a pipe or a shared memory block.
pub fn owned_by_user(object: HANDLE) -> Result<bool> {
    let sid = own_sid()?;
    // SAFETY: the handle is open, and the owner points inside the returned descriptor.
    unsafe {
        let (mut owner, mut descriptor) = (null_mut(), null_mut());
        let code = GetSecurityInfo(
            object,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        );
        ensure!(code == 0, "Could not check the owner (error {code})");
        let same = EqualSid(owner, sid.as_ptr() as PSID) != 0;
        LocalFree(descriptor);
        Ok(same)
    }
}
/// Opens a pipe, unless it belongs to another user. `None` when nobody serves it.
pub async fn connect(name: &str) -> Result<Option<NamedPipeClient>> {
    let client = loop {
        match ClientOptions::new().open(name) {
            Ok(client) => break client,
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        }
    };
    ensure!(
        owned_by_user(client.as_raw_handle() as HANDLE)?,
        "{name} belongs to another user"
    );
    Ok(Some(client))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    #[tokio::test]
    async fn private_pipe() -> Result<()> {
        let name = name("rs-putty-test", &rand::random::<u64>().to_string());
        assert!(connect(&name).await?.is_none());
        let mut s = server(&name, true)?;
        assert!(server(&name, true).is_err());
        let mut c = connect(&name).await?.unwrap();
        s.connect().await?;
        s.write_all(b"hello").await?;
        let mut buf = [0; 5];
        c.read_exact(&mut buf).await?;
        assert_eq!(&buf, b"hello");
        Ok(())
    }
}
