//! Validation and values for explicitly managed memories.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Memory {
    pub id: String,
    pub category: String,
    pub content: String,
    pub source: String,
    pub consent: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryError {
    InvalidId,
    InvalidCategory,
    InvalidContent,
    InvalidSource,
    InvalidLimit,
}

impl Memory {
    pub fn new(
        id: &str,
        category: &str,
        content: &str,
        source: &str,
        consent: bool,
    ) -> Result<Self, MemoryError> {
        validate_id(id)?;
        validate_category(category)?;
        validate_content(content)?;
        validate_source(source)?;
        Ok(Self {
            id: id.to_owned(),
            category: category.to_owned(),
            content: content.to_owned(),
            source: source.to_owned(),
            consent,
        })
    }

    /// Validate the complete edit before changing the memory.
    pub fn edit(&mut self, category: &str, content: &str) -> Result<(), MemoryError> {
        validate_category(category)?;
        validate_content(content)?;
        self.category = category.to_owned();
        self.content = content.to_owned();
        Ok(())
    }
}

pub fn validate_id(id: &str) -> Result<(), MemoryError> {
    if id.trim().is_empty() || id.len() > 256 {
        return Err(MemoryError::InvalidId);
    }
    Ok(())
}

pub fn validate_category(category: &str) -> Result<(), MemoryError> {
    if category.trim().is_empty() || category.len() > 256 {
        return Err(MemoryError::InvalidCategory);
    }
    Ok(())
}

pub fn validate_content(content: &str) -> Result<(), MemoryError> {
    if content.trim().is_empty() || content.len() > 32 * 1024 {
        return Err(MemoryError::InvalidContent);
    }
    Ok(())
}

pub fn validate_source(source: &str) -> Result<(), MemoryError> {
    if source.trim().is_empty() || source.len() > 256 {
        return Err(MemoryError::InvalidSource);
    }
    Ok(())
}

/// Validate a bounded list request.
pub fn validate_limit(limit: u32) -> Result<(), MemoryError> {
    if limit == 0 || limit > 1000 {
        return Err(MemoryError::InvalidLimit);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_memory_fields() {
        assert_eq!(
            Memory::new(" ", "preference", "tea", "user", true),
            Err(MemoryError::InvalidId)
        );
        assert_eq!(
            Memory::new("1", "", "tea", "user", true),
            Err(MemoryError::InvalidCategory)
        );
        assert_eq!(
            Memory::new("1", "preference", " ", "user", true),
            Err(MemoryError::InvalidContent)
        );
        assert_eq!(
            Memory::new("1", "preference", "tea", "", true),
            Err(MemoryError::InvalidSource)
        );
        assert_eq!(
            validate_content(&"a".repeat(32 * 1024 + 1)),
            Err(MemoryError::InvalidContent)
        );
    }

    #[test]
    fn failed_edit_preserves_the_entire_memory() {
        let mut memory = Memory::new("1", "preference", "tea", "user", true).unwrap();
        let original = memory.clone();
        assert_eq!(memory.edit("other", ""), Err(MemoryError::InvalidContent));
        assert_eq!(memory, original);
        memory.edit("habit", "walks").unwrap();
        assert_eq!((&*memory.category, &*memory.content), ("habit", "walks"));
        assert_eq!(
            (&*memory.id, &*memory.source, memory.consent),
            ("1", "user", true)
        );
    }

    #[test]
    fn list_and_delete_inputs_are_bounded() {
        assert!(validate_id("1").is_ok());
        assert_eq!(validate_id(&"x".repeat(257)), Err(MemoryError::InvalidId));
        assert_eq!(validate_limit(0), Err(MemoryError::InvalidLimit));
        assert!(validate_limit(1000).is_ok());
        assert_eq!(validate_limit(1001), Err(MemoryError::InvalidLimit));
    }
}
