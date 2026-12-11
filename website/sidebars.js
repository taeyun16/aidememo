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
        'OPERATIONS',
        'BRANCHES',
      ],
    },
    {
      type: 'category',
      label: 'Reference',
      collapsed: true,
      items: [
        'FEATURES',
        'EVIDENCE',
        'MEASUREMENTS',
        'RELEASE',
        {
          type: 'link',
          label: 'System Comparison',
          href: 'https://github.com/taeyun16/aidememo/blob/main/COMPARE.md',
        },
      ],
    },
  ],
};

module.exports = sidebars;
