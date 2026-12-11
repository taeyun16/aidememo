/** @type {import('@docusaurus/plugin-content-docs').SidebarsConfig} */
const sidebars = {
  docs: [
    {
      type: 'category',
      label: 'Get Started',
      collapsed: false,
      items: ['INTRODUCTION', 'REX', 'INSTALLATION', 'QUICKSTART', 'HANDOFF', 'ARCHITECTURE'],
    },
    {
      type: 'category',
      label: 'Use AideMemo',
      collapsed: false,
      items: [
        'CLI',
        'MCP',
        'SHARED_MEMORY',
        'CODING_AGENTS',
        'CODEX_MULTI_PROFILE',
        'AGENT_WORKFLOWS',
        'SDK',
        'FEATURES',
        'OPERATIONS',
        'BRANCHES',
        'EVIDENCE',
        'MEASUREMENTS',
        'RELEASE',
      ],
    },
  ],
};

module.exports = sidebars;
