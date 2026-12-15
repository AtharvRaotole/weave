const cases = [
  {
    "workspace": "shared",
    "visibility": "private",
    "expected": "requester",
    "original": {
      "actual": "team-inbox",
      "passed": false
    },
    "repaired": {
      "actual": "requester",
      "passed": true
    }
  },
  {
    "workspace": "shared",
    "visibility": "team",
    "expected": "team-inbox",
    "original": {
      "actual": "team-inbox",
      "passed": true
    },
    "repaired": {
      "actual": "team-inbox",
      "passed": true
    }
  },
  {
    "workspace": "personal",
    "visibility": "private",
    "expected": "requester",
    "original": {
      "actual": "requester",
      "passed": true
    },
    "repaired": {
      "actual": "requester",
      "passed": true
    }
  },
  {
    "workspace": "personal",
    "visibility": "team",
    "expected": "requester",
    "original": {
      "actual": "requester",
      "passed": true
    },
    "repaired": {
      "actual": "requester",
      "passed": true
    }
  }
];
