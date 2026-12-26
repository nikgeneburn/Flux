mod Tree;
pub(super) use Tree::Original;

use super::{Catalog, OsError};
use std::fs::File;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, HANDLE};
use windows::Win32::Security::{
    CreatePrivateObjectSecurityEx, DACL_SECURITY_INFORMATION, DestroyPrivateObjectSecurity, GENERIC_MAPPING, GROUP_SECURITY_INFORMATION, GetKernelObjectSecurity,
    GetSecurityDescriptorControl, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SEF_DACL_AUTO_INHERIT, SE_DACL_AUTO_INHERITED, SE_DACL_AUTO_INHERIT_REQ,
    SECURITY_AUTO_INHERIT_FLAGS, SetKernelObjectSecurity, SetSecurityDescriptorControl, TOKEN_QUERY,
};
use windows::Win32::Storage::FileSystem::{
    FILE_ALL_ACCESS, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE, GetVolumeInformationByHandleW,
};
use windows::Win32::System::SystemServices::FILE_PERSISTENT_ACLS;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

struct Child(PSECURITY_DESCRIPTOR);

impl Drop for Child {
    fn drop(&mut self) { let _ = unsafe { DestroyPrivateObjectSecurity(&self.0) }; }
}

struct Level {
    File: Child,
    Folder: Child,
}

pub(super) struct Access {
    Token: OwnedHandle,
    Parent: Vec<usize>,
    Levels: Vec<Level>,
}

impl Access {
    pub fn RequirePrivateStaging(Directory: &File) -> io::Result<()> {
        let Handle = HANDLE(Directory.as_raw_handle());
        let mut Flags = 0;
        unsafe { GetVolumeInformationByHandleW(Handle, None, None, None, Some(&mut Flags), None) }.map_err(OsError)?;
        if Flags & FILE_PERSISTENT_ACLS == 0 {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "This filesystem cannot protect temporary archive data. Choose a destination with Windows file permissions, such as an NTFS drive or an ACL-capable share."));
        }
        Ok(())
    }

    pub fn New(Directory: &File) -> io::Result<Self> {
        let Handle = HANDLE(Directory.as_raw_handle());
        let mut Token = HANDLE::default();
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut Token) }.map_err(OsError)?;
        let Token = unsafe { OwnedHandle::from_raw_handle(Token.0) };
        let Fields = (OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION).0;
        let mut Needed = 0;
        match unsafe { GetKernelObjectSecurity(Handle, Fields, None, 0, &mut Needed) } {
            Err(Reason) => {
                let Problem = OsError(Reason);
                if Problem.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER.0 as i32) { return Err(Problem); }
            }
            Ok(()) => return Err(io::Error::other("Windows could not determine the destination security descriptor size.")),
        }
        if Needed == 0 || Needed > 256 << 10 { return Err(io::Error::other("Invalid destination security descriptor size.")); }
        let mut Parent = vec![0usize; (Needed as usize).div_ceil(size_of::<usize>())];
        let Descriptor = PSECURITY_DESCRIPTOR(Parent.as_mut_ptr().cast());
        unsafe { GetKernelObjectSecurity(Handle, Fields, Some(Descriptor), Needed, &mut Needed) }.map_err(OsError)?;
        Ok(Self { Token, Parent, Levels: Vec::new() })
    }

    fn Child(&self, Parent: PSECURITY_DESCRIPTOR, Folder: bool) -> io::Result<Child> {
        let Mapping = GENERIC_MAPPING { GenericRead: FILE_GENERIC_READ.0, GenericWrite: FILE_GENERIC_WRITE.0, GenericExecute: FILE_GENERIC_EXECUTE.0, GenericAll: FILE_ALL_ACCESS.0 };
        let mut Result = PSECURITY_DESCRIPTOR::default();
        let Token = HANDLE(self.Token.as_raw_handle());
        let mut Control = 0;
        unsafe { GetSecurityDescriptorControl(Parent, &mut Control, &mut 0u32) }.map_err(OsError)?;
        let Managed = Control & SE_DACL_AUTO_INHERITED.0 != 0;
        let Flags = if Managed { SEF_DACL_AUTO_INHERIT } else { SECURITY_AUTO_INHERIT_FLAGS(0) };
        unsafe { CreatePrivateObjectSecurityEx(Some(Parent), None, &mut Result, None, Folder, Flags, Some(Token), &Mapping) }.map_err(OsError)?;
        let Descriptor = Child(Result);
        if Managed {
            unsafe { SetSecurityDescriptorControl(Descriptor.0, SE_DACL_AUTO_INHERIT_REQ, SE_DACL_AUTO_INHERIT_REQ) }.map_err(OsError)?;
        }
        Ok(Descriptor)
    }

    fn ForDepth(&mut self, Depth: usize, Folder: bool) -> io::Result<PSECURITY_DESCRIPTOR> {
        if Depth >= Catalog::MaxDepth { return Err(io::Error::other("The staged directory tree exceeds the supported depth.")); }
        while self.Levels.len() <= Depth {
            let Parent = self.Levels.last().map_or_else(|| PSECURITY_DESCRIPTOR(self.Parent.as_mut_ptr().cast()), |Level| Level.Folder.0);
            self.Levels.push(Level { File: self.Child(Parent, false)?, Folder: self.Child(Parent, true)? });
        }
        let Level = &self.Levels[Depth];
        Ok(if Folder { Level.Folder.0 } else { Level.File.0 })
    }

    pub fn Apply(&mut self, File: &File, Folder: bool, Depth: usize) -> io::Result<()> {
        let Descriptor = self.ForDepth(Depth, Folder)?;
        unsafe { SetKernelObjectSecurity(HANDLE(File.as_raw_handle()), DACL_SECURITY_INFORMATION, Descriptor) }.map_err(OsError)
    }
}
