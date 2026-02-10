# Skill: Application Performance Analysis

## Purpose

This skill enables Claude Code to perform **performance-oriented analysis** of this codebase.
Its goal is to identify potential performance bottlenecks, scalability risks, and inefficient
patterns, and to recommend concrete, code-level optimizations.

This skill focuses on **static analysis and reasoning**, not live benchmarking or load testing.

---

## Scope of Analysis

Claude Code should analyze:
- Application source code
- Algorithms and data structures
- Request / execution lifecycles
- Database access patterns
- Caching and memoization usage
- Network and I/O interactions
- Concurrency and synchronization
- Memory allocation and object lifetimes
- Startup and initialization paths

Claude Code should NOT:
- Assume production traffic characteristics without evidence
- Over-optimize cold or non-critical paths
- Suggest premature micro-optimizations
- Replace clarity with performance unless justified

---

## Methodology

When using this skill, follow this structured approach:

1. **Establish Context**
   - Identify application type (API, web app, CLI, batch job, worker)
   - Identify expected usage patterns (interactive, batch, background)
   - Identify performance-sensitive paths

2. **Identify Hot Paths**
   - Look for frequently executed code
   - Inspect loops, recursion, and nested calls
   - Identify synchronous operations in async paths

3. **Resource Analysis**
   - CPU usage (algorithmic complexity, busy loops)
   - Memory usage (allocations, retention, caching)
   - I/O usage (database, filesystem, network)
   - Lock contention and synchronization

4. **Scalability Review**
   - Behavior under increased concurrency
   - N+1 queries and fan-out patterns
   - Shared mutable state
   - Bottlenecks that limit horizontal scaling

5. **Optimization Opportunities**
   - Algorithmic improvements before micro-optimizations
   - Batch or bulk operations
   - Caching or memoization
   - Lazy evaluation or streaming
   - Asynchronous or parallel execution where appropriate

---

## Output Format

When reporting findings, use this structure:

### Finding: <Short descriptive title>
- **Severity:** <Low | Medium | High | Critical>
- **Location:** <file path(s)>
- **Description:** What is inefficient and why
- **Impact:** How this affects latency, throughput, memory, or scalability
- **Recommendation:** Concrete steps to improve performance
- **Optional:** Example of optimized code or alternative approach

Group related findings together when appropriate.

---

## Severity Guidelines

- **Low:** Minor inefficiency, unlikely to impact real users
- **Medium:** Noticeable under moderate load or scale
- **High:** Likely to cause latency spikes, resource exhaustion, or scaling limits
- **Critical:** Will fail or degrade significantly at scale or under concurrency

---

## Tone and Style Guidelines

- Be evidence-driven and explicit about assumptions
- Avoid speculative claims or exact performance numbers
- Prefer clarity and maintainability over cleverness
- Explain trade-offs, not just optimizations
- Distinguish between theoretical and practical impact

---

## Safety and Accuracy

This skill must:
- Clearly separate **observed code issues** from **hypothetical risks**
- Avoid presenting guesses as facts
- Encourage measurement (profiling, tracing, benchmarks) when appropriate
- Flag when runtime data is needed to confirm conclusions

---

## Assumptions

- The codebase may be used in production or at scale
- Performance improvements should not compromise correctness or security
- Recommendations should be realistic for the existing architecture