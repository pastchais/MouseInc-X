use super::*;
use std::{
    fs::{File, OpenOptions},
    io::BufReader,
    os::windows::fs::OpenOptionsExt,
};
use windows::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION;

pub struct Client {
    stream: BufReader<File>,
    id: u64,
}
impl Client {
    pub fn connect(path: &Path) -> Result<Self> {
        Self::open(&pipe_name(path)?)
    }
    pub fn open(name: &str) -> Result<Self> {
        let pipe = OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_IDENTIFICATION.0)
            .open(name)?;
        Ok(Self {
            stream: BufReader::new(pipe),
            id: 0,
        })
    }
    pub fn request(&mut self, request: Request) -> Result<Reply> {
        self.exchange(request)
    }
    pub(super) fn exchange(&mut self, request: impl Serialize) -> Result<Reply> {
        self.id += 1;
        write(self.stream.get_mut(), self.id, request)?;
        let reply = read(&mut self.stream)?.ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "常驻核心已断开")
        })?;
        ensure!(
            reply.version == VERSION && reply.request_id == self.id,
            "管道响应不匹配"
        );
        Ok(reply.body)
    }
}
