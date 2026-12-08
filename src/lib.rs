//! SkillPilot AI: adaptive developer learning. Skill DNA profile -> deterministic gap analysis on
//! the skill graph -> dependency-ordered roadmap -> progress tracking with versioned replanning ->
//! a bounded tool-calling AI mentor that degrades to a labelled deterministic fallback.

pub mod agent;
pub mod agenteval;
pub mod aisettings;
pub mod app;
pub mod apperr;
pub mod assignments;
pub mod auth;
pub mod config;
pub mod db;
pub mod export;
pub mod gaps;
pub mod goals;
pub mod library;
pub mod llm;
pub mod profile;
pub mod roadmap;
pub mod skillimport;
pub mod skills;
pub mod testdb;
pub mod tutorials;
pub mod web;
