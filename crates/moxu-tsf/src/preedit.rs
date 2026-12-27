//! Pure state model; never writes a host document.
#[derive(Default)]
pub struct Preedit {
    text: String,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Intent {
    Pass,
    Update(String),
    Commit(String),
    Cancel,
}
impl Preedit {
    pub fn key(&mut self, vk: u32) -> Intent {
        match vk {
            0x41 | 0x42 if self.text.len() < 96 => {
                self.text.push(if vk == 0x41 { 'ㄅ' } else { 'ㄆ' });
                Intent::Update(self.text.clone())
            }
            8 if !self.text.is_empty() => {
                self.text.pop();
                if self.text.is_empty() {
                    Intent::Cancel
                } else {
                    Intent::Update(self.text.clone())
                }
            }
            13 if !self.text.is_empty() => Intent::Commit(std::mem::take(&mut self.text)),
            27 if !self.text.is_empty() => {
                self.text.clear();
                Intent::Cancel
            }
            _ => Intent::Pass,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn commit_once() {
        let mut p = Preedit::default();
        assert_eq!(p.key(65), Intent::Update("ㄅ".into()));
        assert_eq!(p.key(66), Intent::Update("ㄅㄆ".into()));
        assert_eq!(p.key(13), Intent::Commit("ㄅㄆ".into()));
        assert_eq!(p.key(13), Intent::Pass);
    }
    #[test]
    fn cancel_and_pass() {
        let mut p = Preedit::default();
        assert_eq!(p.key(90), Intent::Pass);
        p.key(65);
        assert_eq!(p.key(27), Intent::Cancel);
        assert_eq!(p.key(13), Intent::Pass);
    }
}
